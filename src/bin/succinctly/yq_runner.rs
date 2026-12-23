//! yq-compatible command runner for succinctly.
//!
//! This module implements a yq-compatible CLI interface using the succinctly
//! YAML semi-indexing and jq expression evaluator.

/// The library's `owned_null!`: a null [`OwnedValue`] however it was spelled (#2802).
macro_rules! owned_null {
    () => {
        succinctly::jq::OwnedValue::Null
            | succinctly::jq::OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _)
    };
}

use anyhow::{Context, Result};
use indexmap::{IndexMap, IndexSet};
use std::cell::Cell;
use std::collections::hash_map::DefaultHasher;
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::hash::{Hash, Hasher};
use std::io::{BufWriter, IsTerminal, Read, Write};
use std::path::Path;

use succinctly::jq::document::{
    checked_cursors_key, effective_keys, resolve_display_key, tail_gap_ok, DisplayKeyGuard,
    DocumentCursor, DocumentElements, DocumentFields, DocumentValue, IndentSpec, JsonConvention,
};
use succinctly::jq::escape::AsciiEscapeWriter;
use succinctly::jq::eval_generic::{
    check_nesting_depth, depth_guard_panic_message, eval_each_with_cursor_using,
    eval_with_cursor_using, eval_yq_slice_of_nodes, is_quoted_string_style,
    to_owned as generic_to_owned, to_owned_cursor as generic_to_owned_cursor,
    to_owned_with_comments, to_owned_with_comments_pruned, to_owned_yaml_cursor,
    validate_streamed_cursors, AnchorMark, CommentTree, GenericResult, KeyMeta, LazyElem,
    MappingMergeRecord, MergeEntryRecord, MergeSlotRecord, NodeMeta, ObjectBuilder, SilentKind,
    KEY_STYLE_PLAIN_MERGE, KEY_STYLE_STRING, VALUE_STYLE_STRING,
};
use succinctly::jq::stream::StreamFailure;
use succinctly::jq::{
    self, alias_identity, assert_value_tree_depth, is_alias_sensitive_assign,
    nesting_depth_exceeded_message, nonfinite_display_string, nonfinite_literal_display,
    sync_aliased_paths, sync_merged_members, ArithOp, AssignOp, Builtin, CollectionKey, DefScope,
    EvalError, Expr, FormatType, KeyNote, KeyNotes, Literal, LuaOptions, MergeFlags, MetaSlot,
    NumberRepr, ObjectKey, ObjectMap, OwnedValue, QueryResult, TomlCommentSource, XmlOptions,
    YqOutputEncoder, YqSemantics,
};
use succinctly::json::light::JsonCursor;
use succinctly::json::validate;
use succinctly::json::JsonIndex;
use succinctly::yaml::flow_layout::{flow_continuation, render_flow, FlowItem};
use succinctly::yaml::{
    collect_alias_groups, deeper_yaml_indent, format_float_yq_yaml, format_float_yq_yaml_nested,
    go_yaml_block_scalar, go_yaml_dom_scalar, go_yaml_double_quoted_scalar,
    go_yaml_explicit_key_scalar, go_yaml_forces_double_quotes, go_yaml_key_is_simple,
    go_yaml_resolved_tag, go_yaml_single_quoted_line_feed, go_yaml_tagged_str_scalar,
    go_yaml_unicode_separator_scalar, opens_block_scalar, resolve_plain_yq, stream_json_sequence,
    stream_yaml_sequence, ResolvedScalar, YamlCursor, YamlIndex, YamlValue,
};

use super::m2_gate::{
    can_use_m2_streaming_yq, eval_all_key_rename_per_document, eval_all_matches_per_document,
    is_array_of_nodes, is_slice_of_nodes,
};
use super::{FrontMatterMode, InputFormat, OnError, OutputFormat, YqCommand};
use crate::cli::front_matter;
use crate::cli::output::{
    self, exit_codes, flush_then_err, ColorScheme, DiagStyle, ErrorSink, InputLocation,
    JsonFormatOpts, LoudFlushWriter, OutSink, Terminator,
};

mod go_yaml_color;
mod input_csv;
mod input_decode;
mod input_ini;
mod input_props;
mod input_toml;
mod input_xml;
mod input_xml_tables;
mod node_info;
use go_yaml_color::YamlColorizer;
use input_decode::{TranscodeOptions, TranscodedInput};
use succinctly::text::stream_region::{current_region, StreamRegion};
mod ea_presentation;
mod fold_copies;
mod reshape_presentation;
mod source_positions;
mod source_presentation;

mod sinks;
use sinks::*;

/// Apply `--ascii-output` to a JSON render (#1700).
///
/// Wraps `$sink` in [`AsciiEscapeWriter`] when the flag is set and passes it
/// through untouched when it is not, so the default path keeps exactly the
/// code it had before — no per-write branch, and no extra layer between the
/// M2 streamers and the writer (the `if` costs one predictable test per
/// streaming call, not one per character). `$body` is duplicated across the
/// two arms, but the `--ascii-output` arm streams through one shared
/// `&mut dyn AsciiSink` (#1993), so each streamer is instantiated once for it
/// rather than once per sink type.
///
/// Why the `dyn`: #1983's first version wrapped each sink in a concrete
/// `AsciiEscapeWriter`, which monomorphized every streamer a second time across
/// the six use sites — +108 KB (+1.3%) of release binary on arm64 and +123 KB
/// (+1.1%) on x86_64, and an interleaved A/B of the *default* path reading
/// +0.49% median with all 8 rows slower on a 7950X (`.` and `.[]` over 1 MB and
/// 10 MB `users`/`navigation`, against a control floor of −0.00% / 4-of-8). The
/// shared sink took back 62 KB (arm64) and 74 KB (x86_64) of that and put the
/// 7950X's default path at −1.12% median, 2 of 8 slower, against a −0.03%
/// control floor; the M4 Pro reads +0.18% against a −0.41% floor. The price is a
/// virtual call per write on the `--ascii-output` path itself, +0.8% (M4 Pro)
/// and +0.9% (7950X) median there, which the flag's rarity accepts. The
/// distinct sink types (`ColorSink` five times, the `--inplace` `FmtWriter`
/// once) still each instantiate the default arm, which is the pre-#1983 count;
/// folding the escaping into `ColorSink` itself would remove the rest, at the
/// cost of a branch in every `write_str` of the default path. See
/// `docs/parsing/yaml.md` (O13).
///
/// Escaping the *sink* rather than teaching the streamers an `ascii` flag is
/// sound because of a property of JSON rather than of any particular writer —
/// see [`AsciiEscapeWriter`]'s own comment for that argument. What it buys is
/// that the flag cannot be missed at one of the streamers' three separate
/// string-writing routes (`stream_json_string` and the two quoted-scalar
/// transcoders); what it costs is that every JSON write route *in this file*
/// has to go through this macro instead. Since `can_stream_json_output_style`
/// no longer excludes `--ascii-output`, a route that skipped it would stream
/// raw UTF-8 under the flag.
///
/// Three of the six use sites are reachable — both arms of `stream_cursor!`
/// and `--slurp`'s `stream_json_sequence` — and
/// `test_ascii_output_covers_every_live_json_route_1700` in
/// `tests/yq_cli_tests.rs` pins those against exactly that failure. The other
/// three (the two `stream_json_document` calls and `--inplace`'s direct
/// `FmtWriter`) are in `_ =>` arms this file documents as defensive fallbacks
/// no input reaches, so they carry the wrap without a test to hold it: a
/// probe at each of the six sites showed every non-`--slurp` invocation —
/// file, multi-document, `--inplace` and `-C` alike — landing on the identity
/// arm. Wrap them anyway; #757's lesson in `docs/compliance/yq/limitations.md`
/// is that routes move, and this is the loss such a move would cause.
macro_rules! json_ascii {
    ($ascii:expr, $sink:expr, |$out:ident| $body:expr) => {{
        let sink = $sink;
        if $ascii {
            let mut escaped = AsciiEscapeWriter::new(sink);
            let mut shared: &mut dyn AsciiSink = &mut escaped;
            let $out = &mut shared;
            $body
        } else {
            let $out = sink;
            $body
        }
    }};
}

mod config;
use config::*;

mod display_keys;
use display_keys::*;

mod read_input;
use read_input::*;

mod split_docs;
use split_docs::*;

mod gather_docs;
use gather_docs::*;

mod parse_docs;
use parse_docs::*;

mod evaluate;
use evaluate::*;

mod write_targets;
use write_targets::*;

mod reconcile;
use reconcile::*;

mod split_files;
use split_files::*;

mod anchor_soundness;
use anchor_soundness::*;

mod alias_marks;
use alias_marks::*;

mod unbind;
use unbind::*;

mod copied_presentation;
use copied_presentation::*;

mod spellings;
use spellings::*;

mod meta_targets;
use meta_targets::*;

mod map_meta;
use map_meta::*;

mod meta_resolve;
use meta_resolve::*;

mod meta_apply;
use meta_apply::*;

mod write_then_parent;
use write_then_parent::*;

mod alias_write;
use alias_write::*;

mod pipe_splits;
use pipe_splits::*;

mod seq_writes;
use seq_writes::*;

mod nav_helpers;
use nav_helpers::*;

mod cursor_eval;
use cursor_eval::*;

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
/// end (and one with a comment of its own replaces it), a block collection on its dash, as the
/// head comment of its first member (#4231). A block mapping key moves the pending comment aside,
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
fn defer_held_line_comments(value: &OwnedValue, tree: &mut CommentTree, pretty: bool) {
    let mut held = HeldComments::default();
    defer_held_line_comments_at(value, tree, pretty, &mut held, 0, false);
}

/// The slots go-yaml's emitter holds a line comment (and, under `-P`, a sequence's trailing
/// collection foot comment, #6334) in until a line takes it, for [`defer_held_line_comments`].
#[derive(Default)]
struct HeldComments {
    /// `emitter.LineComment`: the next line that ends writes it, and a node that brings a comment
    /// of its own replaces it.
    pending: Option<String>,
    /// `emitter.key_line_comment`: the pending comment a block mapping key moved aside, for the
    /// next mapping value that can take it. The next key that finds a pending comment replaces it.
    key: Option<String>,
    /// A foot comment from the last element of a block sequence when that element is itself a
    /// non-empty collection, carried to the next mapping entry line under `-P` (#6334).
    foot: Option<Vec<String>>,
}

/// Whether `value` is a collection with members, the only kind a line comment is held after.
fn is_non_empty_collection(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Object(members) => !members.is_empty(),
        OwnedValue::Array(items) => !items.is_empty(),
        _ => false,
    }
}

/// Whether `value`, with `tree` for its presentation, is written as a block collection: lines of
/// its own below the line it opens on. An alias is one line, and an empty collection is written
/// `{}` / `[]`.
fn is_written_as_block(value: &OwnedValue, tree: &CommentTree, pretty: bool) -> bool {
    tree.alias_name().is_none()
        && is_non_empty_collection(value)
        && (pretty || tree.style() != "flow")
}

/// Give a collection whose tree has no member trees (a `Leaf`, which a write that changed the
/// node's kind leaves, or a [`CommentTree::Silent`] one, #6880) the childless tree of its kind, with
/// its own metadata, so a held comment can be placed on a member. A member's tree is added only
/// where one is placed; an absent one reads as the empty tree, as every member of either does.
fn unfold_members(tree: &mut CommentTree, value: &OwnedValue) {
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
fn apply_tostring_styles(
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
fn tree_with_tostring_styles(value: &OwnedValue, strip_style: bool) -> CommentTree {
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
    next_has_key: bool,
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
                    next_has_key || idx < last_idx,
                );
                if idx < last_idx {
                    if let Some(foot) = held.foot.take() {
                        if slot.meta().value_foot().is_empty() {
                            *slot.meta_mut() = slot.meta().with_value_foot(foot);
                        }
                    }
                }
                if clear_key {
                    tree.clear_key_comment(key);
                } else if let Some(comment) = on_key {
                    tree.set_key_comment(key, comment);
                }
            }
        }
        (OwnedValue::Array(items), CommentTree::Array(..)) => {
            for (i, child) in items.iter().enumerate() {
                let CommentTree::Array(_, slots) = &mut *tree else {
                    break; // patchcov: coverage tolerate-line reason="unreachable: the match arm above proved the tree is an Array and nothing in the loop changes its variant"
                };
                if i >= slots.len() {
                    // An item the tree never saw (one the write added) has nothing to move, but
                    // can still take a held comment.
                    if held.pending.is_none() && held.key.is_none() {
                        continue;
                    }
                    slots.resize_with(i + 1, CommentTree::empty);
                }
                // A collection item opens on its dash, and the writer puts a comment there as the
                // head comment of the item's first member (#4231).
                if is_written_as_block(child, &slots[i], pretty) {
                    if let Some(comment) = held.pending.take() {
                        head_comment_first_member(&mut slots[i], child, comment);
                    }
                }
                defer_held_line_comments_at(
                    child,
                    &mut slots[i],
                    pretty,
                    held,
                    depth + 1,
                    next_has_key && i + 1 == items.len(),
                );
                // #6334: under `-P`, go-yaml holds the foot of a sequence's last element when that
                // element is a non-empty collection and prints it after the next mapping entry line.
                if pretty
                    && next_has_key
                    && i + 1 == items.len()
                    && is_written_as_block(child, &slots[i], pretty)
                    && !slots[i].meta().foot_comment().is_empty()
                {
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
/// Prepend `comment` to the head comment of the first member of the non-empty collection `value`
/// (`tree` is its tree), where the writer renders the comment on a collection item's dash line.
fn head_comment_first_member(tree: &mut CommentTree, value: &OwnedValue, comment: String) {
    // A collection with no tree for its members (a collapsed one, #6880, or the `Leaf` a write that
    // changed the node's kind leaves, #7230) gets an empty one for each, as in the full tree.
    unfold_members(tree, value);
    let first = match (tree, value) {
        (CommentTree::Array(_, items), OwnedValue::Array(_)) => {
            if items.is_empty() {
                items.push(CommentTree::empty());
            }
            items.first_mut()
        }
        (CommentTree::Object(_, fields, _), OwnedValue::Object(members)) => {
            match members.keys().next() {
                Some(key) => {
                    if !fields.contains_key(key) {
                        fields.insert(key.to_owned(), CommentTree::empty());
                    }
                    fields.get_mut(key)
                }
                None => None, // patchcov: coverage tolerate-line reason="unreachable: only a non-empty collection, written in block style, is given a held comment on its dash"
            }
        }
        _ => None,
    };
    if let Some(first) = first {
        let mut head = vec![comment];
        head.extend(first.meta().head_comment().iter().cloned());
        let meta = first
            .meta()
            .with_head_foot(head, first.meta().foot_comment().to_vec());
        *first.meta_mut() = meta;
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
fn strip_presentation_style(value: &OwnedValue, tree: &CommentTree) -> CommentTree {
    strip_presentation_style_at_depth(value, tree, 0)
}

/// Whether yq's encoder keeps a *quoted* string quoted under `-P` (#3614): the YAML 1.1 bool
/// spellings, in any case (`y`, `Yes`, `ON`, `nO`, ...). `-P` strips every other quoted string to
/// plain unless plain would read back as another type; for these it writes the source's own
/// quote style back (`"yes"` stays double, `'on'` stays single), where a plain `off` stays
/// plain. Captured against yq v4.53.3 over 38 spellings in each source style.
fn is_yaml_11_bool_word(text: &str) -> bool {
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
        "single" | "double" if is_yaml_11_bool_word(text) => style,
        s if is_quoted_string_style(s) => VALUE_STYLE_STRING,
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
            CommentTree::leaf(
                if keeps_tagged_spelling || keeps_number_tag || keeps_str_tag {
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
                },
            )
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
                            || (key_meta.is_quoted() && !key_meta.is_tagged()))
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

mod result_writer;
use result_writer::*;

mod emit_yaml;
use emit_yaml::*;

/// Parse a `--argjson` value into an `OwnedValue`.
///
/// #2052: validated by [`validate::validate_jq_lenient`] -- this crate's own
/// RFC 8259 validator in jq's accept-set -- then materialized through the
/// *same* `JsonIndex` + `to_owned_canonicalizing_numbers_at_depth` pair
/// `parse_input`'s own `--input-format json` arm uses. Before that it was
/// `serde_json::from_str` with a retry against `jq_runner`'s text-rewriting
/// normalizer chain; see `jq_runner::parse_json_value` for why the chain
/// went away.
///
/// Materializing the way yq's own JSON input already does, rather than
/// through `serde_json::Value`, is what keeps this function's #978
/// convention intact now that the normalized copy it used to reparse no
/// longer exists: `--argjson` still discards a number literal's source
/// spelling (`1.500` -> `1.5`, `1.0` -> `1`) exactly as `-p json` does, and
/// still does *not* preserve it the way `succinctly jq`'s own `--argjson`
/// does (#1058 fixed fidelity for jq mode deliberately, not for yq -- real
/// mikefarah/yq has no `--argjson` flag at all, so there is no oracle to
/// match on fidelity, and yq's `--input-format json` path discards it on
/// purpose). It also brings the stray-comma rejection that materializer
/// already carries (`[1,]`, `[,]`, #2262/#2781) to this flag for free,
/// where `serde_json` was previously the only thing refusing them.
///
/// A magnitude-overflowing literal (`--argjson x 1e400`) stays rejected,
/// which `serde_json`'s own "number out of range" used to provide for free
/// and [`has_non_finite_number`] now provides deliberately. **This is the
/// half of #2052 where the two modes part company** (ADR-0018 rule 2 -- the
/// mode decides): jq 1.7.1 accepts `1e400` as `1E+400`, so jq mode now does
/// too, but real yq's own JSON input path refuses it
/// (`printf '{"a":1e400}' | yq -p json '.a'` is
/// `strconv.ParseFloat: parsing "1e400": value out of range`, v4.53.3), and
/// this materializer has nowhere to put an infinity: YAML output would
/// render `.inf` -- which real yq then cannot read back
/// (`yq -o=json` on `.inf` is `strconv.ParseFloat: parsing ".inf": invalid
/// syntax`) -- and `-o=json` printed a silent `null` until #6867, exactly the
/// outcome #1095 added the serde gate to prevent.
fn parse_json_value(s: &str) -> Result<OwnedValue> {
    let s = s.trim();
    if s.is_empty() {
        return Ok(OwnedValue::Null);
    }
    // A bare trailing dot (`5.`) is read, as the `-p json` reader reads it (#6063).
    validate::Validator::new(s.as_bytes())
        .jq_lenient()
        .validate()
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    let index = JsonIndex::build(s.as_bytes());
    let cursor = index.root(s.as_bytes());
    let value = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), &cursor, 0)
        .map_err(|e| anyhow::anyhow!("invalid JSON: {s}: {e}"))?;
    if has_non_finite_number(&value) {
        return Err(anyhow::anyhow!("invalid JSON: {s}: number out of range"));
    }
    Ok(value)
}

/// Whether `value` holds a number too large for `f64` to represent, at any
/// depth (#2052).
///
/// The acceptance half of `parse_json_value`'s overflow rule above: an
/// `f64` that came from a literal is non-finite only if that literal
/// overflowed. jq's own non-finite spellings (`nan`, `NaN5`, `Infinity`,
/// `-inf`), which the shared lenient validator admits since #2877, never
/// get this far -- `to_owned_canonicalizing_numbers_at_depth` refuses them
/// at the arm they reach, so this stays the overflow check it was. A
/// leading `+` (`+1`) is finite and *is* admitted, consistent with the
/// `007`/`.5` this flag already takes under #2052's `-p json` mirroring
/// convention; real yq has no `--argjson` at all, so there is no oracle
/// either way. Checked over the materialized value rather than the source
/// text because the overflow is a property of the conversion, not of the
/// spelling -- `1e400`, `-1e400` and `1e400000000000` are all different
/// texts and one outcome.
fn has_non_finite_number(value: &OwnedValue) -> bool {
    match value {
        OwnedValue::Float(f) => !f.is_finite(),
        OwnedValue::Array(items) => items.iter().any(has_non_finite_number),
        OwnedValue::Object(map) => map.values().any(has_non_finite_number),
        _ => false,
    }
}

/// Parse variables from command line arguments.
fn parse_variables(args: &YqCommand) -> Result<EvalContext> {
    let mut context = EvalContext::default();

    // Process --arg (string values)
    for chunk in args.arg.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = OwnedValue::String(chunk[1].clone().into());
            context.named.insert(name, value);
        }
    }

    // Process --argjson (JSON values)
    for chunk in args.argjson.chunks(2) {
        if chunk.len() == 2 {
            let name = chunk[0].clone();
            let value = parse_json_value(&chunk[1])
                .with_context(|| format!("invalid JSON for --argjson {name}"))?;
            context.named.insert(name, value);
        }
    }

    Ok(context)
}

/// Build the `$ARGS` special variable (`{named, positional}`), mirroring
/// `jq_runner::build_args_var`.
///
/// yq has no positional-argument flags (`--args`/`--jsonargs`), so `positional`
/// is always an empty array; `named` carries the `--arg`/`--argjson` values.
fn build_args_var(context: &EvalContext) -> OwnedValue {
    let mut args_obj = IndexMap::new();
    args_obj.insert(
        "named".to_string(),
        OwnedValue::Object(context.named.clone().into()),
    );
    args_obj.insert("positional".to_string(), OwnedValue::array());
    OwnedValue::Object(args_obj.into())
}

/// Whether `expr` mentions the `split_doc` builtin anywhere.
///
/// Decides whether output uses per-result document separators.
///
/// Was 199 lines of hand-written traversal, exhaustive over `Expr` but ending
/// its inner `Builtin` match in `_ => false` -- so twelve sub-expression-
/// carrying builtins were treated as leaves and `split_doc` hidden inside one
/// of them went unreported. `jq::walk::builtin_kids` has no wildcard arm, so
/// that class of miss is now a compile error rather than a silent wrong
/// answer (#1309).
fn contains_split_doc(expr: &Expr) -> bool {
    jq::walk::contains_builtin(expr, |b| matches!(b, Builtin::SplitDoc))
}

/// yq's `eval` (`e`) and `eval-all` (`ea`) subcommands (#7040).
///
/// cobra takes the first positional argument as the subcommand when it names one, wherever the
/// flags stand around it (`yq -n e 1`, `yq e -n 2`), and only the first (`yq .a e d.yaml` reads
/// `e` as a file). `eval` is the root command's own behaviour, so the word is dropped; `eval-all`
/// also evaluates once over every document, as `--eval-all` does. The word is case-sensitive.
fn resolve_subcommand(args: &mut YqCommand) {
    let all_at_once = match args.filter.as_deref() {
        Some("e" | "eval") => false,
        Some("ea" | "eval-all") => true,
        _ => return,
    };
    args.eval_all |= all_at_once;
    // The next positional is the expression, or the first file when there is none to take.
    args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
}

/// Whether yq reads `path` as a file when it decides what its first positional argument is: it
/// exists (a symlink is followed) and is not a directory (`maybeFile`, `cmd/utils.go`).
fn names_a_file(path: &str) -> bool {
    std::fs::metadata(path).is_ok_and(|meta| !meta.is_dir())
}

/// yq's `processArgs` (#7027): which positional arguments are the expression and which are files.
///
/// With neither `--expression` nor `--from-file`, the first positional is looked up on the file
/// system, because yq lets the expression be left out:
///
/// - a name that ends in `.yq` and is a file holds the expression (`yq x.yq d.yaml`);
/// - `-` and any other file are inputs, and the expression is `.` (`yq d.yaml`);
/// - anything else, including a directory, is the expression.
///
/// An empty `--expression` is no `--expression`, as in yq.
fn resolve_positionals(args: &mut YqCommand) {
    if args.expression.as_deref() == Some("") {
        args.expression = None;
    }
    if args.from_file.is_some() || args.expression.is_some() {
        return;
    }
    let Some(first) = args.filter.clone() else {
        return;
    };
    if first.ends_with(".yq") && names_a_file(&first) {
        // The rest are inputs: `from_file` makes the next positional the first of them.
        args.from_file = Some(std::path::PathBuf::from(first));
        args.filter = (!args.files.is_empty()).then(|| args.files.remove(0));
    } else if first == "-" || names_a_file(&first) {
        // An empty expression is `.`, and every positional is a file.
        args.expression = Some(String::new());
    }
}

/// Get input files from arguments.
fn get_input_files(args: &YqCommand) -> Vec<String> {
    // When --from-file is used, the 'filter' field becomes the first input file
    // because the filter comes from a file instead of command line
    let mut files = Vec::new();

    if args.from_file.is_some() || args.expression.is_some() {
        // When --from-file or --expression (#7025) is used, the first positional arg (if any) is an
        // input file
        if let Some(ref first_file) = args.filter {
            files.push(first_file.clone());
        }
    }

    // Add remaining files
    files.extend(args.files.iter().cloned());

    files
}

/// Collapse a top-level `Partial(prefix, Error|Break)` into a bare
/// `Error`/`Break`, discarding `prefix`. Real yq streams nothing before a
/// top-level error/break (#2392) — `evaluate_yaml_cursor` and
/// `query_result_to_owned_values` apply the identical rule by merging into
/// their existing `Error`/`Break` match arms directly, but the M2 streaming
/// path (`stream_cursor!` below) has no match statement to merge into, so
/// this collapses the result before it reaches `produces_output()`/
/// `stream_yaml`/`stream_json`. `Halt` keeps its prefix (jq's own `halt`
/// contract, #791/#1897) and passes through unchanged.
fn discard_yq_partial_prefix<V: DocumentValue>(result: GenericResult<V>) -> GenericResult<V> {
    match result {
        GenericResult::Partial(_, jq::Control::Error(e)) => GenericResult::Error(e),
        GenericResult::Partial(_, jq::Control::Break(label)) => GenericResult::Break(label),
        other => other,
    }
}

/// What a streamed query's branches answered, in order (#5283): the one result of a query that is
/// not a comma (no allocation, this is the per-document hot path), or those of a top-level comma.
enum BranchResults<V: DocumentValue> {
    One(Option<GenericResult<V>>),
    Many(std::vec::IntoIter<GenericResult<V>>),
}

impl<V: DocumentValue> Iterator for BranchResults<V> {
    type Item = GenericResult<V>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::One(result) => result.take(),
            Self::Many(results) => results.next(),
        }
    }
}

/// An array of document nodes (#3475) that fails to decode is the failure, and prints nothing.
///
/// The streamers write each node as they read it, so a scalar that fails to decode (`"x\q"`), a
/// complex key that collides with another after its display form, or a node past the depth limit
/// would be found with the array already half written. The owned route this replaces found all
/// three before it wrote a byte; [`validate_streamed_cursors`] is that walk, instantiated to build nothing, which goes past the
/// evaluator's depth limit while the stack has room (#8513).
/// Every element of an [`is_array_of_nodes`] array is a cursor of a `from_cursors` source, so
/// gathering them copies pointers (the `select` ran while the array was built). Were that to fail,
/// the streamer gathers the same elements the same way before it writes a byte, so the failure is
/// its to report and there is nothing here to validate.
fn validated_array_of_nodes<V: DocumentValue>(result: GenericResult<V>) -> GenericResult<V> {
    if let GenericResult::LazySeq(seq) = &result {
        // #8444: a slice's cursors are read in place, where a drained copy holds them again.
        if let Some(nodes) = seq.slice_cursors() {
            if let Err(error) = validate_streamed_cursors::<YqSemantics, _>(nodes) {
                return GenericResult::Error(error);
            }
            return result;
        }
        if let Ok(items) = seq.as_ref().clone().drain_atomic() {
            let nodes = items.iter().filter_map(|item| match item {
                LazyElem::Cursor(node) => Some(node),
                _ => None,
            });
            if let Err(error) = validate_streamed_cursors::<YqSemantics, _>(nodes) {
                return GenericResult::Error(error);
            }
        }
    }
    result
}

/// Evaluate each of `branches` against `cursor` and collapse a partial failure the way a lone
/// query does (#2392).
///
/// A comma that fails in any branch prints nothing for the others (#2392, #4856), so the first
/// failed branch is the only result streamed and its diagnostic is the whole output. That covers a
/// failure the evaluation raised; one found while a later branch streams (an undecodable scalar)
/// comes after the earlier branches were written, as it does for `.[]`.
fn stream_branch_results<C: DocumentCursor + Copy>(
    branches: &[&Expr],
    cursor: C,
    validate_nodes: bool,
) -> BranchResults<C::Value> {
    let eval = |branch: &Expr| {
        // #8444: a slice alone is the sequence of its element nodes, and atomic like an array of
        // nodes (#3475), so each is checked before the first byte is written.
        if validate_nodes {
            if let Some(nodes) = eval_yq_slice_of_nodes(branch, cursor) {
                return validated_array_of_nodes(nodes);
            }
        }
        let result =
            discard_yq_partial_prefix(eval_with_cursor_using::<YqSemantics, _>(branch, cursor));
        // #3475: an array of nodes reads its elements for the first time while they stream, and an
        // array is atomic, so each is checked before the first byte is written.
        if validate_nodes {
            validated_array_of_nodes(result)
        } else {
            result
        }
    };
    if let [only] = branches {
        return BranchResults::One(Some(eval(only)));
    }
    // #8522: settle any `LazySeq` branch (such as `map(...)`) before checking `is_failure()`
    // so a later branch that raises while draining (`a, map(.x.y)`) suppresses earlier branches
    // of the same document too, matching yq without touching the single-branch hot path above.
    let mut results: Vec<_> = branches
        .iter()
        .map(|branch| eval(branch).settle_lazy_seq())
        .collect();
    if let Some(at) = results.iter().position(GenericResult::is_failure) {
        results = vec![results.swap_remove(at)];
    }
    BranchResults::Many(results.into_iter())
}

/// A document's results with each one's document and file index, as yq's printer reads them to
/// place its `---` separators (ADR-0030 P3b, #2427), for a filter whose results may or may not be
/// nodes of the input document (`.a, "x"`, `.z // "x"`).
///
/// The results are the ones [`stream_branch_results`] would answer for the whole program, by the
/// sink route that knows each one's origin as it is pushed: a failure is the document's only
/// result (#2392), a lazy sequence is settled first when there are several (#8522), and a halt
/// ends the results it follows.
fn results_with_origins<C: DocumentCursor + Copy>(
    expr: &Expr,
    cursor: C,
) -> (
    BranchResults<C::Value>,
    std::vec::IntoIter<jq::ResultOrigin>,
) {
    let (results, origins) = generic_results_with_origins(expr, cursor);
    (
        BranchResults::Many(results.into_iter()),
        origins.into_iter(),
    )
}

/// [`results_with_origins`]'s results and origins, for either output route. A failure or a halt
/// has no origin, so the origins can be fewer than the results.
fn generic_results_with_origins<C: DocumentCursor + Copy>(
    expr: &Expr,
    cursor: C,
) -> (Vec<GenericResult<C::Value>>, Vec<jq::ResultOrigin>) {
    let mut results = Vec::new();
    let mut origins = Vec::new();
    let control = jq::eval_each_with_cursor_and_origins(expr, cursor, &mut |result, origin| {
        results.push(result);
        origins.push(origin);
        true
    });
    let failed = |result| (vec![result], Vec::new());
    let halt = match control {
        None => None,
        Some(jq::Control::Error(e)) => return failed(GenericResult::Error(e)),
        Some(jq::Control::Break(label)) => return failed(GenericResult::Break(label)),
        Some(jq::Control::Halt(code)) => Some(code),
    };
    if results.len() > 1 {
        let mut settled = Vec::with_capacity(results.len());
        for result in results {
            let result = result.settle_lazy_seq();
            match result {
                GenericResult::Error(_) | GenericResult::Break(_) => return failed(result),
                GenericResult::Halt(code) => {
                    origins.truncate(settled.len());
                    settled.push(GenericResult::Halt(code));
                    return (settled, origins);
                }
                other => settled.push(other),
            }
        }
        results = settled;
    }
    if let Some(code) = halt {
        results.push(GenericResult::Halt(code));
    }
    (results, origins)
}

/// How [`DomOrigins`] tracks per-result origins for a file (#2427, #9474).
#[derive(Clone, Copy, PartialEq, Eq)]
enum DomOriginsMode {
    /// Ordinary stdout YAML run (#2427): only separates `---`, so document 0 of file 0 needs no
    /// per-result tracking (its results all compare as `(0, 0)`).
    SeparatorsOnly,
    /// `--split-exp` over a filter whose results are all nodes of the input document (#9474):
    /// records each non-empty document's real `local_document` index without running the
    /// origin-tracking evaluator.
    LocalOnly,
    /// `--split-exp` over a filter that may mix document nodes and fresh values (#9474): reads
    /// every result's `(document, file, detached)` origin, including document 0 of file 0.
    AllDocuments,
}

/// The DOM route's share of ADR-0030 P3b (#2427): while a file is evaluated, each document's
/// results' origins, in the order of its results.
struct DomOrigins {
    file: usize,
    mode: DomOriginsMode,
    /// The documents' origins, filed so far.
    origins: FileOrigins,
    /// Reusable scratch buffer holding the last evaluation's origins before
    /// [`file_dom_origins`] commits them into `origins`.
    last: Vec<jq::ResultOrigin>,
    /// Whether `last` was populated by the current document's evaluation.
    has_last: bool,
}

/// Tag byte for a document whose origins were not read (`None`).
const ORIGIN_TAG_ABSENT: u8 = 0;
/// Tag byte for a document with zero results.
const ORIGIN_TAG_EMPTY: u8 = 1;
/// Prefix tags `0x80..=0xBF` add `1..=64` to the decoder's `cur_doc`.
const ORIGIN_TAG_SKIP_BASE: u8 = 0x80;
const ORIGIN_TAG_SKIP_MAX: u8 = 0xBF;
/// Prefix tag followed by a LEB128 `usize` setting `cur_doc` directly.
const ORIGIN_TAG_SET_DOC: u8 = 0xC0;
/// LEB128 `len` results, all with origin `(0, 0)`.
const ORIGIN_TAG_ALL_ZERO: u8 = 0xC1;
/// LEB128 `len` results, all with origin `(local_doc, file)`.
const ORIGIN_TAG_ALL_LOCAL: u8 = 0xC2;
/// LEB128 `len` followed by `len.div_ceil(8)` LSB-first bitmask bytes
/// (bit 1 = `(local_doc, file)`, bit 0 = `(0, 0)`).
const ORIGIN_TAG_BITMASK: u8 = 0xC3;
/// LEB128 `len` results stored verbatim in `FileOrigins::extra` (lossless fallback).
const ORIGIN_TAG_EXTRA: u8 = 0xC4;
/// Inline tag (`2..=127`) + LEB128 `count` consecutive documents sharing that tag.
const ORIGIN_TAG_REPEAT: u8 = 0xC5;

fn write_origin_varint(out: &mut Vec<u8>, mut value: usize) {
    loop {
        let byte = (value & 0x7f) as u8;
        value >>= 7;
        if value == 0 {
            out.push(byte);
            break;
        }
        out.push(byte | 0x80);
    }
}

fn read_origin_varint(bytes: &mut &[u8]) -> Option<usize> {
    let mut value = 0usize;
    let mut shift = 0u32;
    loop {
        let (&byte, rest) = bytes.split_first()?;
        *bytes = rest;
        if shift >= usize::BITS {
            return None;
        }
        value |= ((byte & 0x7f) as usize) << shift;
        if (byte & 0x80) == 0 {
            return Some(value);
        }
        shift += 7;
    }
}

/// Compact byte-stream encoding of every result's origin across one file's documents (#2427,
/// #8940).
///
/// Most results in document `d` of file `f` have origin either `(0, 0)` (fresh/detached) or
/// `(d, f)` (a node of that document). Documents with 1..=6 such results pack into a single tag
/// byte `2..=127` (`(1 << len) | mask`), and consecutive documents sharing the same inline tag
/// run-length encode (`tail_run` / `ORIGIN_TAG_REPEAT`), keeping 600k-document streams to 0–1 MB
/// instead of 24–40 MB. Any non-standard `(document, file)` pair or `usize` index beyond `u32`
/// is preserved losslessly with no truncation.
struct FileOrigins {
    file: usize,
    bytes: Vec<u8>,
    extra: Vec<jq::ResultOrigin>,
    /// Next `local_document` that continues without a jump prefix (valid while `!next_doc_overflow`).
    next_doc: usize,
    /// Trailing run count of consecutive documents sharing `tail_tag` (`0` = no active run).
    tail_count: usize,
    /// Inline tag (`2..=127`) for the trailing run when `tail_count > 0`.
    tail_tag: u8,
    /// Set after recording `local_document == usize::MAX` so the next document emits `SET_DOC`.
    next_doc_overflow: bool,
}

const _: () = assert!(core::mem::size_of::<FileOrigins>() <= 80);

impl Default for FileOrigins {
    fn default() -> Self {
        Self::new(0)
    }
}

impl FileOrigins {
    fn new(file: usize) -> Self {
        Self {
            file,
            bytes: Vec::new(),
            extra: Vec::new(),
            next_doc: 0,
            tail_count: 0,
            tail_tag: 0,
            next_doc_overflow: false,
        }
    }

    fn advance_next_doc(&mut self, local_document: usize) {
        match local_document.checked_add(1) {
            Some(next) => {
                self.next_doc = next;
                self.next_doc_overflow = false;
            }
            None => {
                self.next_doc = 0;
                self.next_doc_overflow = true;
            }
        }
    }

    fn inline_tag(&self, local_document: usize, origins: &[jq::ResultOrigin]) -> Option<u8> {
        let len = origins.len();
        if len == 0 || len > 6 {
            return None;
        }
        let mut mask = 0u8;
        for (i, origin) in origins.iter().enumerate() {
            if origin.detached && origin.document == 0 && origin.file == 0 {
                // bit stays 0 -> fresh/detached (0, 0, detached: true)
            } else if !origin.detached
                && origin.document == local_document
                && origin.file == self.file
            {
                mask |= 1u8 << i;
            } else {
                return None;
            }
        }
        Some((1u8 << len) | mask)
    }

    fn flush_tail_run(&mut self) {
        let count = core::mem::take(&mut self.tail_count);
        let tag = self.tail_tag;
        match count {
            0 => {}
            1 => self.bytes.push(tag),
            2 => {
                self.bytes.push(tag);
                self.bytes.push(tag);
            }
            _ => {
                self.bytes.push(ORIGIN_TAG_REPEAT);
                self.bytes.push(tag);
                write_origin_varint(&mut self.bytes, count);
            }
        }
    }

    fn emit_doc_jump(&mut self, local_document: usize) {
        if let Some(skip) = (!self.next_doc_overflow)
            .then(|| local_document.checked_sub(self.next_doc))
            .flatten()
            .filter(|skip| (1..=64).contains(skip))
        {
            self.bytes.push(ORIGIN_TAG_SKIP_BASE + (skip - 1) as u8);
            return;
        }
        self.bytes.push(ORIGIN_TAG_SET_DOC);
        write_origin_varint(&mut self.bytes, local_document);
    }

    fn push_inline_tag(&mut self, local_document: usize, tag: u8) {
        if !self.next_doc_overflow && self.next_doc == local_document {
            self.advance_next_doc(local_document);
            if self.tail_count > 0 && self.tail_tag == tag {
                self.tail_count += 1;
                return;
            }
            self.flush_tail_run();
            self.tail_tag = tag;
            self.tail_count = 1;
            return;
        }
        self.flush_tail_run();
        self.emit_doc_jump(local_document);
        self.advance_next_doc(local_document);
        self.tail_tag = tag;
        self.tail_count = 1;
    }

    fn prepare_non_inline(&mut self, local_document: usize) {
        self.flush_tail_run();
        if self.next_doc_overflow || self.next_doc != local_document {
            self.emit_doc_jump(local_document);
        }
        self.advance_next_doc(local_document);
    }

    fn push_all_zero(&mut self, local_document: usize, len: usize) {
        if len == 0 {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
        } else if len <= 6 {
            self.push_inline_tag(local_document, 1u8 << len);
        } else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ALL_ZERO);
            write_origin_varint(&mut self.bytes, len);
        }
    }

    fn push_all_local(&mut self, local_document: usize, len: usize) {
        if len == 0 {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
        } else if len <= 6 {
            self.push_inline_tag(local_document, (1u8 << len) | ((1u8 << len) - 1));
        } else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ALL_LOCAL);
            write_origin_varint(&mut self.bytes, len);
        }
    }

    fn push_document(&mut self, local_document: usize, origins: Option<&[jq::ResultOrigin]>) {
        let Some(slice) = origins else {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_ABSENT);
            return;
        };
        if slice.is_empty() {
            self.prepare_non_inline(local_document);
            self.bytes.push(ORIGIN_TAG_EMPTY);
            return;
        }
        if let Some(tag) = self.inline_tag(local_document, slice) {
            self.push_inline_tag(local_document, tag);
            return;
        }
        self.prepare_non_inline(local_document);
        let len = slice.len();
        let is_zero = |o: &jq::ResultOrigin| o.detached && o.document == 0 && o.file == 0;
        let is_local = |o: &jq::ResultOrigin| {
            !o.detached && o.document == local_document && o.file == self.file
        };
        if slice.iter().all(is_zero) {
            self.bytes.push(ORIGIN_TAG_ALL_ZERO);
            write_origin_varint(&mut self.bytes, len);
        } else if slice.iter().all(is_local) {
            self.bytes.push(ORIGIN_TAG_ALL_LOCAL);
            write_origin_varint(&mut self.bytes, len);
        } else if slice.iter().all(|o| is_zero(o) || is_local(o)) {
            self.bytes.push(ORIGIN_TAG_BITMASK);
            write_origin_varint(&mut self.bytes, len);
            let start = self.bytes.len();
            self.bytes.resize(start + len.div_ceil(8), 0);
            for (i, o) in slice.iter().enumerate() {
                if is_local(o) {
                    self.bytes[start + (i >> 3)] |= 1u8 << (i & 7);
                }
            }
        } else {
            self.bytes.push(ORIGIN_TAG_EXTRA);
            write_origin_varint(&mut self.bytes, len);
            self.extra.extend_from_slice(slice);
        }
    }

    fn iter(&self) -> FileOriginsIter<'_> {
        FileOriginsIter {
            file: self.file,
            bytes: &self.bytes,
            extra: &self.extra,
            cur_doc: 0,
            active_count: 0,
            active_tag: 0,
            tail_count: self.tail_count,
            tail_tag: self.tail_tag,
        }
    }

    #[cfg(test)]
    fn heap_bytes(&self) -> usize {
        self.bytes.capacity() + self.extra.capacity() * core::mem::size_of::<jq::ResultOrigin>()
    }
}

enum DocOriginsKind<'a> {
    Inline {
        mask: u8,
        index: u8,
        len: u8,
    },
    AllZero {
        remaining: usize,
    },
    AllLocal {
        remaining: usize,
    },
    Bitmask {
        bytes: &'a [u8],
        index: usize,
        len: usize,
    },
    Extra(core::slice::Iter<'a, jq::ResultOrigin>),
}

/// Iterator over one document's decoded [`jq::ResultOrigin`] values.
struct DocOrigins<'a> {
    local_doc: usize,
    file: usize,
    kind: DocOriginsKind<'a>,
}

impl Iterator for DocOrigins<'_> {
    type Item = jq::ResultOrigin;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.kind {
            DocOriginsKind::Inline { mask, index, len } => {
                if *index >= *len {
                    return None;
                }
                let local = (*mask & (1u8 << *index)) != 0;
                *index += 1;
                Some(if local {
                    jq::ResultOrigin {
                        document: self.local_doc,
                        file: self.file,
                        detached: false,
                    }
                } else {
                    FRESH_RESULT
                })
            }
            DocOriginsKind::AllZero { remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                Some(FRESH_RESULT)
            }
            DocOriginsKind::AllLocal { remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                Some(jq::ResultOrigin {
                    document: self.local_doc,
                    file: self.file,
                    detached: false,
                })
            }
            DocOriginsKind::Bitmask { bytes, index, len } => {
                if *index >= *len {
                    return None;
                }
                let local = (bytes[*index >> 3] & (1u8 << (*index & 7))) != 0;
                *index += 1;
                Some(if local {
                    jq::ResultOrigin {
                        document: self.local_doc,
                        file: self.file,
                        detached: false,
                    }
                } else {
                    FRESH_RESULT
                })
            }
            DocOriginsKind::Extra(iter) => iter.next().copied(),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let len = self.len();
        (len, Some(len))
    }
}

impl ExactSizeIterator for DocOrigins<'_> {
    fn len(&self) -> usize {
        match &self.kind {
            DocOriginsKind::Inline { index, len, .. } => (*len - *index) as usize,
            DocOriginsKind::AllZero { remaining } | DocOriginsKind::AllLocal { remaining } => {
                *remaining
            }
            DocOriginsKind::Bitmask { index, len, .. } => *len - *index,
            DocOriginsKind::Extra(iter) => iter.len(),
        }
    }
}

/// Sequential decoder over the documents recorded in a [`FileOrigins`].
struct FileOriginsIter<'a> {
    file: usize,
    bytes: &'a [u8],
    extra: &'a [jq::ResultOrigin],
    cur_doc: usize,
    active_count: usize,
    active_tag: u8,
    tail_count: usize,
    tail_tag: u8,
}

impl<'a> FileOriginsIter<'a> {
    fn decode_inline(&self, local_doc: usize, tag: u8) -> DocOrigins<'a> {
        let len = 7 - tag.leading_zeros() as u8;
        let mask = tag & ((1u8 << len) - 1);
        DocOrigins {
            local_doc,
            file: self.file,
            kind: DocOriginsKind::Inline {
                mask,
                index: 0,
                len,
            },
        }
    }
}

impl<'a> Iterator for FileOriginsIter<'a> {
    type Item = Option<DocOrigins<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.active_count > 0 {
            let doc = self.cur_doc;
            self.cur_doc = self.cur_doc.wrapping_add(1);
            self.active_count -= 1;
            return Some(Some(self.decode_inline(doc, self.active_tag)));
        }

        while let Some((&tag, rest)) = self.bytes.split_first() {
            self.bytes = rest;
            match tag {
                ORIGIN_TAG_SKIP_BASE..=ORIGIN_TAG_SKIP_MAX => {
                    let skip = (tag - ORIGIN_TAG_SKIP_BASE) as usize + 1;
                    self.cur_doc = self.cur_doc.wrapping_add(skip);
                }
                ORIGIN_TAG_SET_DOC => {
                    self.cur_doc = read_origin_varint(&mut self.bytes)?;
                }
                ORIGIN_TAG_ABSENT => {
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(None);
                }
                ORIGIN_TAG_EMPTY => {
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: 0,
                        file: self.file,
                        kind: DocOriginsKind::AllZero { remaining: 0 },
                    }));
                }
                2..=127 => {
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(self.decode_inline(doc, tag)));
                }
                ORIGIN_TAG_REPEAT => {
                    let (&inline_tag, rest) = self.bytes.split_first()?;
                    self.bytes = rest;
                    let count = read_origin_varint(&mut self.bytes)?;
                    if count == 0 {
                        continue;
                    }
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    if count > 1 {
                        self.active_tag = inline_tag;
                        self.active_count = count - 1;
                    }
                    return Some(Some(self.decode_inline(doc, inline_tag)));
                }
                ORIGIN_TAG_ALL_ZERO => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::AllZero { remaining: len },
                    }));
                }
                ORIGIN_TAG_ALL_LOCAL => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::AllLocal { remaining: len },
                    }));
                }
                ORIGIN_TAG_BITMASK => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    let nbytes = len.div_ceil(8);
                    if self.bytes.len() < nbytes {
                        return None;
                    }
                    let (mask_bytes, rest) = self.bytes.split_at(nbytes);
                    self.bytes = rest;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::Bitmask {
                            bytes: mask_bytes,
                            index: 0,
                            len,
                        },
                    }));
                }
                ORIGIN_TAG_EXTRA => {
                    let len = read_origin_varint(&mut self.bytes)?;
                    if self.extra.len() < len {
                        return None;
                    }
                    let (slice, rest) = self.extra.split_at(len);
                    self.extra = rest;
                    let doc = self.cur_doc;
                    self.cur_doc = self.cur_doc.wrapping_add(1);
                    return Some(Some(DocOrigins {
                        local_doc: doc,
                        file: self.file,
                        kind: DocOriginsKind::Extra(slice.iter()),
                    }));
                }
                _ => return None,
            }
        }

        if self.tail_count > 0 {
            let doc = self.cur_doc;
            self.cur_doc = self.cur_doc.wrapping_add(1);
            self.tail_count -= 1;
            return Some(Some(self.decode_inline(doc, self.tail_tag)));
        }

        None
    }
}

thread_local! {
    static DOM_ORIGINS: core::cell::RefCell<Option<DomOrigins>> =
        const { core::cell::RefCell::new(None) };
}

/// Collects [`DomOrigins`] for one file until dropped.
#[must_use]
struct DomOriginsScope;

impl DomOriginsScope {
    fn enter(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::SeparatorsOnly)
    }

    fn enter_local(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::LocalOnly)
    }

    fn enter_all(file: usize) -> Self {
        Self::enter_mode(file, DomOriginsMode::AllDocuments)
    }

    fn enter_mode(file: usize, mode: DomOriginsMode) -> Self {
        DOM_ORIGINS.with(|origins| {
            *origins.borrow_mut() = Some(DomOrigins {
                file,
                mode,
                origins: FileOrigins::new(file),
                last: Vec::new(),
                has_last: false,
            });
        });
        Self
    }

    /// The origins of each document of the file with results.
    fn take_documents() -> FileOrigins {
        DOM_ORIGINS.with(|origins| {
            origins
                .borrow_mut()
                .as_mut()
                .map(|origins| std::mem::take(&mut origins.origins))
                .unwrap_or_default()
        })
    }
}

impl Drop for DomOriginsScope {
    fn drop(&mut self) {
        DOM_ORIGINS.with(|origins| *origins.borrow_mut() = None);
    }
}

/// Suspends [`DOM_ORIGINS`] while evaluating a re-indexed sub-document so its synthetic document-0
/// cursor cannot overwrite the caller document's per-result origins (#9474).
#[must_use]
struct PauseDomOrigins(Option<DomOrigins>);

impl PauseDomOrigins {
    fn enter() -> Self {
        Self(DOM_ORIGINS.with(|origins| origins.borrow_mut().take()))
    }
}

impl Drop for PauseDomOrigins {
    fn drop(&mut self) {
        if let Some(saved) = self.0.take() {
            DOM_ORIGINS.with(|origins| *origins.borrow_mut() = Some(saved));
        }
    }
}

/// Whether the DOM route reads the origin of each result of `document` (#2427, #9474): in
/// `SeparatorsOnly` mode not for the first file's first document, whose results all compare as
/// `(0, 0)`; in `AllDocuments` mode (`--split-exp`) for every document so fresh values read
/// `filename == ""`; in `LocalOnly` mode never (each document's results are all local).
fn dom_reads_origins(document: Option<usize>) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins
            .borrow()
            .as_ref()
            .is_some_and(|origins| match origins.mode {
                DomOriginsMode::SeparatorsOnly => {
                    origins.file > 0 || document.is_some_and(|d| d > 0)
                }
                DomOriginsMode::LocalOnly => false,
                DomOriginsMode::AllDocuments => true,
            })
    })
}

/// Fast pre-check before reading `cursor.document_index()` (#4871): whether `DOM_ORIGINS` is active
/// in a per-result mode and does not yet hold `results` origins (#9474).
fn dom_may_miss_origins(results: usize) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins.borrow().as_ref().is_some_and(|origins| {
            origins.mode != DomOriginsMode::LocalOnly
                && (!origins.has_last || origins.last.len() != results)
        })
    })
}

/// Whether `DOM_ORIGINS` expected `results` per-result origins for `document` and does not hold a
/// matching batch yet (#9474).
fn dom_missing_origins(document: Option<usize>, results: usize) -> bool {
    DOM_ORIGINS.with(|origins| {
        origins.borrow().as_ref().is_some_and(|origins| {
            let wanted = match origins.mode {
                DomOriginsMode::SeparatorsOnly => {
                    origins.file > 0 || document.is_some_and(|d| d > 0)
                }
                DomOriginsMode::LocalOnly => false,
                DomOriginsMode::AllDocuments => true,
            };
            wanted && (!origins.has_last || origins.last.len() != results)
        })
    })
}

/// If `DOM_ORIGINS` wanted per-result origins for `cursor`'s document but a presentation-preserving
/// shortcut inside [`evaluate_yaml_cursor_in_document`] returned without recording them (or
/// recorded origins for a rewritten expression), compute them from the authoritative
/// origin-tracking evaluator while [`evaluate_yaml_cursor`]'s document scopes are still active
/// (#9474).
#[cold]
#[inline(never)]
fn ensure_dom_origins<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
    expr: &Expr,
    local_idx: usize,
    results_len: usize,
) {
    if !dom_missing_origins(Some(local_idx), results_len) {
        return;
    }
    if jq::walk::any_subexpr(expr, &mut |e| {
        matches!(
            e,
            Expr::Builtin(
                Builtin::Debug | Builtin::DebugMsg(_) | Builtin::Stderr | Builtin::System(..)
            )
        )
    }) {
        return;
    }
    let (_, origins) = generic_results_with_origins(expr, cursor);
    if origins.len() == results_len {
        set_last_dom_origins(origins);
    }
}

/// The origin of every result of each top-level comma branch of `expr` over `document`, where each
/// branch's is known from its text (#2427): a branch whose results are all nodes of the document
/// has the document's own, one whose results are all built with no document has document and
/// file 0 (`"x"` in a later file is still file 0 in yq). `None` when any branch is neither, whose
/// results' origins only the evaluation knows (`.a + 1` takes the literal's when `.a` is null).
fn dom_branch_origins(
    branches: &[&Expr],
    document: Option<usize>,
) -> Option<Vec<jq::ResultOrigin>> {
    let file = DOM_ORIGINS.with(|origins| origins.borrow().as_ref().map(|origins| origins.file))?;
    branches
        .iter()
        .map(|branch| {
            if crate::cli::yq_result_document::results_are_input_documents(branch) {
                Some(jq::ResultOrigin {
                    document: document.unwrap_or(0),
                    file,
                    detached: false,
                })
            } else if crate::cli::yq_result_document::results_have_no_document(branch) {
                Some(FRESH_RESULT)
            } else {
                None
            }
        })
        .collect()
}

/// Discards any pending origins recorded for a document that produced no results.
fn clear_last_dom_origins() {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            origins.has_last = false;
            origins.last.clear();
        }
    });
}

/// Files the origins of the results a document's evaluation answered: `results` of them, or none
/// when they cannot be paired with the results (the caller then separates as before).
fn file_dom_origins(local_document: usize, results: usize) {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            if origins.mode == DomOriginsMode::LocalOnly {
                origins.has_last = false;
                origins.last.clear();
                origins.origins.push_all_local(local_document, results);
                return;
            }
            let first_document = origins.mode == DomOriginsMode::SeparatorsOnly
                && origins.file == 0
                && local_document == 0;
            let has_last = origins.has_last;
            origins.has_last = false;
            if has_last && origins.last.len() == results {
                origins
                    .origins
                    .push_document(local_document, Some(&origins.last));
            } else if first_document {
                origins.origins.push_all_zero(local_document, results);
            } else {
                origins.origins.push_document(local_document, None);
            }
            origins.last.clear();
        }
    });
}

/// Records the origins of the results the DOM route converted from one evaluation, replacing any
/// an earlier evaluation of the same document recorded.
fn set_last_dom_origins(last: impl IntoIterator<Item = jq::ResultOrigin>) {
    DOM_ORIGINS.with(|origins| {
        if let Some(origins) = origins.borrow_mut().as_mut() {
            origins.last.clear();
            origins.last.extend(last);
            origins.has_last = true;
        }
    });
}

/// yq's printer rule for `---` (`printer.go` v4.53.3, #2427): a result is separated from the one
/// printed before it when its document differs from that result's, or its file from the first
/// printed result's.
#[derive(Default)]
struct PrintedOrigins {
    /// The last printed result's origin, and the first printed result's file.
    printed: Cell<Option<(jq::ResultOrigin, usize)>>,
}

impl PrintedOrigins {
    /// Whether a result of `origin` is written after a `---`, if anything was printed before it.
    fn separates(&self, origin: jq::ResultOrigin) -> bool {
        self.printed.get().is_some_and(|(last, first_file)| {
            last.document != origin.document || origin.file != first_file
        })
    }

    /// A result of `origin` was printed.
    fn printed(&self, origin: jq::ResultOrigin) {
        let first_file = self.printed.get().map_or(origin.file, |(_, file)| file);
        self.printed.set(Some((origin, first_file)));
    }
}

/// Main entry point for the yq command.
///
/// Runs [`run_yq_inner`] behind the net for the depth guards yq's own write
/// pipeline asserts (#3278): `owned_value_align_hash`,
/// `reconcile_presentation_at_depth`, `scan_anchor_soundness`,
/// `strip_presentation_style_at_depth` and `emit_yaml_value_at_depth` each
/// `assert_value_tree_depth` on the *result* of an evaluation that already
/// succeeded (`.a |= deep(400)` builds a value past `MAX_VALUE_TREE_DEPTH`
/// with no adversarial document involved), so there is no `Result` to thread
/// the signal through without re-signing the whole emission recursion. This
/// boundary reports exactly that panic -- and only that one -- as the
/// diagnostic `run_jq` already gives it, exiting with yq's own error status;
/// any other panic is re-raised unchanged.
pub fn run_yq(args: YqCommand) -> Result<i32> {
    KEPT_INPUTS.with(|kept| *kept.borrow_mut() = None);
    let (code, into_first_file) = run_yq_once(args)?;
    // #9042: nothing is written after an error, `-e` finding no match or a halt.
    let succeeded = code == exit_codes::SUCCESS && !super::stdin_offset::halted();
    let Some(plan) = into_first_file.filter(|_| succeeded) else {
        return Ok(code);
    };
    // #8520: ADR-0018 rule 4(a) — YAML that does not read back is not written. Over one file it
    // is rendered again as `--unwrapScalar=false` would; here the results are streamed, and a
    // second run cannot be trusted to produce them again (a filter or a `load` read from a pipe,
    // `now`), so the run is refused.
    if plan.check_readback {
        if let Some(err) = plan.unreadable()? {
            anyhow::bail!(
                "cannot write in-place output to {}: rendered YAML does not read back ({err}); --unwrapScalar=false writes strings as YAML",
                plan.files[0]
            );
        }
    }
    plan.commit()?;
    Ok(code)
}

/// An `-i` run over several files without `--eval-all` (#9042): yq writes every file's results into
/// the first one and leaves the others as they are. The run is the stdout one, its output collected
/// here, and [`run_yq`] writes it once the run has succeeded.
struct IntoFirstFile {
    output: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
    files: Vec<String>,
    input_format: InputFormat,
    output_format: OutputFormat,
    front_matter: Option<FrontMatterMode>,
    document: Option<usize>,
    check_readback: bool,
    /// The files whose front-matter body the run printed.
    bodies_written: Vec<usize>,
}

impl IntoFirstFile {
    /// Each file's documents as the run read them.
    fn sources(&self) -> Result<Vec<Vec<GatheredSource>>> {
        rewind_kept_inputs();
        let format = resolve_run_input_format(self.input_format, &self.files);
        let mut sources = Vec::new();
        for file in &self.files {
            let (documents, _) = gather_input_sources(
                std::slice::from_ref(file),
                format,
                self.front_matter,
                false,
                self.output_format,
                false,
                false,
            )?;
            sources.push(documents);
        }
        Ok(sources)
    }

    /// Why the YAML to be written does not read back, if it does not.
    fn unreadable(&self) -> Result<Option<succinctly::yaml::YamlError>> {
        let mut yaml = self.output.borrow().clone();
        // A front matter's body is the input's own text, not YAML to read back.
        // Each printed body is read as the separator its closing line is. The last one ends the
        // output, so they are found from the end: a body that is only that line is otherwise any
        // separator.
        if self.front_matter.is_some() {
            let sources = self.sources()?;
            let mut end = yaml.len();
            for &file in self.bodies_written.iter().rev() {
                let Some(body) = sources[file]
                    .first()
                    .and_then(|(_, _, body, ..)| body.as_ref())
                else {
                    continue;
                };
                if let Some(at) = yaml[..end]
                    .windows(body.len())
                    .rposition(|w| w == body.as_slice())
                {
                    yaml.splice(at..at + body.len(), *b"---\n");
                    end = at;
                }
            }
        }
        if yaml.is_empty() {
            return Ok(None);
        }
        Ok(YamlIndex::build_yq(&yaml).err())
    }

    fn commit(&self) -> Result<()> {
        let sources = self.sources()?;
        // #3463: a complex mapping key would be written back as `""`.
        for (file, documents) in self.files.iter().zip(&sources) {
            for (bytes, format, _, had_bom, _) in documents {
                if *format != InputFormat::Json {
                    refuse_yaml_complex_keys_for_inplace(bytes, file, *had_bom)?;
                }
            }
        }
        // #8172: a first file holding no document `--doc` selects keeps its bytes.
        if let Some(target) = self.document {
            if eval_all_documents(&sources[0], Some(target))?.is_empty() {
                return Ok(());
            }
        }
        let mut output = self.output.borrow().clone();
        // yq writes the first file's body after the first results printed, whichever input they
        // are from. Here each body follows its own input's results, so a first file that selected
        // nothing would lose its body.
        if !self.bodies_written.contains(&0) {
            if let Some(body) = sources[0]
                .first()
                .and_then(|(_, _, body, ..)| body.as_ref())
            {
                // A later file's body that ends the output without a line break would run into
                // this one (#9308). A result that ends it, under `-o=xml` say, is left as yq
                // writes it.
                let unterminated = self
                    .bodies_written
                    .last()
                    .and_then(|&file| sources[file].first()?.2.as_ref())
                    .is_some_and(|last| {
                        !matches!(last.last(), None | Some(b'\n' | b'\r')) && output.ends_with(last)
                    });
                if unterminated {
                    output.extend_from_slice(front_matter::body_line_ending(body));
                }
                output.extend_from_slice(body);
            }
        }
        write_in_place(Path::new(&self.files[0]), &output)
    }
}

/// One run of [`run_yq`], with what `-i` over several files has left to write.
fn run_yq_once(args: YqCommand) -> Result<(i32, Option<IntoFirstFile>)> {
    // yq dies of SIGPIPE on a closed standard output or error whatever it inherited, a blocked
    // mask included (#7732, #7857).
    super::sigpipe::restore_default_on_this_thread();
    super::jq_runner::silence_depth_guard_panic_line();
    STREAM_TAIL_ERROR.with(|e| *e.borrow_mut() = None);
    UNREADABLE_FILE_ERROR.with(|e| *e.borrow_mut() = None);
    let mut into_first_file = None;
    let outcome = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        jq::with_value_depth_on_stack_floor(|| run_yq_inner(args, &mut into_first_file))
    }));
    let code = match outcome {
        // #2839, #8907: what was good before the bad value or document is out; now the error.
        Ok(Ok(code)) if code == exit_codes::SUCCESS || code == exit_codes::YQ_FAILURE => {
            if let Some(message) = STREAM_TAIL_ERROR.with(|e| e.borrow_mut().take()) {
                eprintln!("Error: {message}");
                return Ok((exit_codes::YQ_FAILURE, None));
            }
            Ok(code)
        }
        Ok(result) => result,
        Err(payload) => {
            let Some(message) = depth_guard_panic_message(&*payload) else {
                std::panic::resume_unwind(payload);
            };
            eprintln!("Error: {message}");
            Ok(exit_codes::YQ_FAILURE)
        }
    };
    Ok((code?, into_first_file))
}

/// The escapes yq reads in `--lua-prefix` and `--lua-suffix` (#6924): `\n`, `\r`, `\t`, `\\`, `\'` and `\"`.
/// Any other backslash stays.
fn unescape_lua_option(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            let read = match chars.peek() {
                Some('n') => Some('\n'),
                Some('r') => Some('\r'),
                Some('t') => Some('\t'),
                Some('\\') => Some('\\'),
                Some('\'') => Some('\''),
                Some('"') => Some('"'),
                _ => None,
            };
            if let Some(read) = read {
                chars.next();
                out.push(read);
                continue;
            }
        }
        out.push(c);
    }
    out
}

/// yq's `--header-preprocess` (default true, #7025): whether the leading blank, comment, `%YAML`
/// and `---` lines of a YAML input are slurped as a header. A process-wide setting, as yq's own is
/// one of its decoder's preferences.
static HEADER_PREPROCESS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(true);

/// Whether the front matter being indexed came after a byte-order mark, which the split drops:
/// set by [`apply_front_matter`], and again by [`enter_gathered_front_matter`] for a route that
/// splits every file before it indexes any.
static FRONT_MATTER_AFTER_BOM: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

fn run_yq_inner(mut args: YqCommand, into_first_file: &mut Option<IntoFirstFile>) -> Result<i32> {
    jq::clear_toml_decoder_comments();
    HEADER_PREPROCESS.store(args.header_preprocess, std::sync::atomic::Ordering::Relaxed);
    succinctly::jq::set_yq_header_preprocess(args.header_preprocess);
    FRONT_MATTER_AFTER_BOM.store(false, std::sync::atomic::Ordering::Relaxed);
    MARKED_FRONT_MATTERS.with(|files| files.borrow_mut().clear());
    // #7025: yq's `--string-interpolation` is a process-wide setting of its lexer.
    succinctly::jq::set_yq_string_interpolation(args.string_interpolation);
    // #7025: yq's `--yaml-fix-merge-anchor-to-spec` is a process-wide setting of its traversal.
    succinctly::yaml::set_merge_anchor_to_spec(args.yaml_fix_merge_anchor_to_spec);

    // `-j` is real yq's deprecated `--tojson` (#1731): cobra prints the warning while parsing
    // flags, so before everything else (`--version` included), and the alias is applied after
    // flag parsing, so it wins over `-o` whichever came first.
    if args.tojson {
        eprintln!("Flag --tojson has been deprecated, please use -o=json instead");
        args.output_format = OutputFormat::Json;
    }

    // #7025: `--split-exp-file` is `--split-exp` read from a file. It wins over `--split-exp`, and an
    // empty file means no split at all (`--split-exp-file empty --split-exp X` prints normally), as in
    // yq v4.53.3.
    if let Some(path) = args.split_exp_file.take() {
        let text = std::fs::read_to_string(&path)
            .with_context(|| format!("failed to read split expression file: {}", path.display()))?;
        args.split_exp = (!text.is_empty()).then_some(text);
    }

    // #7040: the `eval` and `eval-all` subcommands, then #7027: what the first positional is,
    // before anything reads `filter` or `files`.
    resolve_subcommand(&mut args);
    resolve_positionals(&mut args);

    // #7025: `--security-disable-env-ops` and `--security-disable-file-ops`, for the whole run.
    let _security_scope = jq::enter_security_scope(
        args.security_disable_env_ops,
        args.security_disable_file_ops,
        args.security_enable_system_operator,
    );

    // yq's `-o` defaults to `auto` (#6703): the run's own input format, picked once from the first
    // file's extension (#4394). A `.json` file prints JSON; standard input, `.yaml`, `.yml` and any
    // other name print YAML. There is nothing to match under `-n`, `-R` or `--front-matter`, and an
    // explicit `-p` keeps the old YAML default (yq v4.53.3 says so in a deprecation warning, #5721).
    // Resolved here once, so everything below reads a concrete format; `OutputConfig::for_source`
    // still resolves it per source for a caller that builds one from an unresolved `Auto`.
    // `-p base64` / `-p uri`, or a first file named `*.base64` / `*.uri` under `-p auto` (#6925): each
    // input is decoded to one string and read as the JSON string holding it, so from here on the run
    // is a `-p json` run. `-p props` (or `*.properties`, `*.props`, `*.p`) reads each input as the
    // YAML text of its document, a `-p yaml` run. A file picked by its extension prints in the same
    // format (`-o auto`).
    // `-R` (a succinctly extension) reads raw lines whatever `-p` says, and `--front-matter` keeps
    // reading a file's front matter as YAML unless the format was asked for, as for a `*.json` file.
    let string_format = if args.raw_input
        || (args.front_matter.is_some() && args.input_format == InputFormat::Auto)
    {
        None
    } else {
        TranscodedInput::for_run(args.input_format, &get_input_files(&args))
    };
    TRANSCODED_INPUT.store(
        TranscodedInput::code(string_format),
        std::sync::atomic::Ordering::SeqCst,
    );
    if args.output_format == OutputFormat::Auto {
        let nothing_to_match = args.null_input || args.raw_input || args.front_matter.is_some();
        let json_input = args.input_format == InputFormat::Auto
            && resolve_run_input_format(InputFormat::Auto, &get_input_files(&args))
                == InputFormat::Json;
        let by_extension = args.input_format == InputFormat::Auto && !nothing_to_match;
        // `*.kyaml` and `*.ky` are read as YAML and printed as KYAML (#6925).
        let kyaml_input = by_extension
            && get_input_files(&args)
                .first()
                .and_then(|file| lowercase_extension(file))
                .is_some_and(|extension| matches!(extension.as_str(), "kyaml" | "ky"));
        args.output_format = match string_format {
            Some(TranscodedInput::Base64) if by_extension => OutputFormat::Base64,
            Some(TranscodedInput::Uri) if by_extension => OutputFormat::Uri,
            Some(TranscodedInput::Props) if by_extension => OutputFormat::Props,
            Some(TranscodedInput::Csv) if by_extension => OutputFormat::Csv,
            Some(TranscodedInput::Tsv) if by_extension => OutputFormat::Tsv,
            Some(TranscodedInput::Ini) if by_extension => OutputFormat::Ini,
            Some(TranscodedInput::Xml) if by_extension => OutputFormat::Xml,
            Some(TranscodedInput::Toml) if by_extension => OutputFormat::Toml,
            Some(_) => OutputFormat::Yaml,
            None if json_input && !nothing_to_match => OutputFormat::Json,
            None if kyaml_input => OutputFormat::Kyaml,
            None => OutputFormat::Yaml,
        };
    }
    // KYAML is YAML to the reader: every route below is the `-p yaml` one.
    if args.input_format == InputFormat::Kyaml {
        args.input_format = InputFormat::Yaml;
    }
    if let Some(format) = string_format {
        args.input_format = format.reads_as();
    }
    PROPS_ARRAY_BRACKETS.store(
        args.properties_array_brackets,
        std::sync::atomic::Ordering::SeqCst,
    );
    CSV_AUTO_PARSE.store(args.csv_auto_parse, std::sync::atomic::Ordering::SeqCst);
    TSV_AUTO_PARSE.store(args.tsv_auto_parse, std::sync::atomic::Ordering::SeqCst);
    INI_PRESERVE_QUOTES.store(
        args.ini_preserve_quotes,
        std::sync::atomic::Ordering::SeqCst,
    );
    TOML_OUTPUT.store(
        matches!(args.output_format, OutputFormat::Toml | OutputFormat::Props),
        std::sync::atomic::Ordering::SeqCst,
    );
    YAML_OUTPUT.store(
        args.output_format == OutputFormat::Yaml && !args.pretty_print,
        std::sync::atomic::Ordering::SeqCst,
    );
    *XML_INPUT_OPTIONS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(input_xml::XmlOptions {
        attribute_prefix: args.xml_attribute_prefix.clone(),
        content_name: args.xml_content_name.clone(),
        proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
        directive_name: args.xml_directive_name.clone(),
        keep_namespace: args.xml_keep_namespace,
        raw_token: args.xml_raw_token,
        skip_directives: args.xml_skip_directives,
        skip_proc_inst: args.xml_skip_proc_inst,
        strict: args.xml_strict_mode,
    });

    // #7025: yq's `--debug-node-info` takes the printer's place, so the flags that choose how a
    // result is written (`-o`, `-I`, `-r`, `-0`, `-C`, `-P`, `-N`) have no effect.
    // `eval-all` has a printer of its own and ignores it.
    let describes_nodes = args.debug_node_info && !args.eval_all;
    // The printer takes 4 below; `tostring` keeps the run's own `-I`, as yq's does (#9029).
    let encoder_indent = usize::from(args.indent);
    node_info::set_enabled(describes_nodes, args.pretty_print);
    PRETTY_PRINT.store(
        args.pretty_print && !describes_nodes,
        std::sync::atomic::Ordering::Relaxed,
    );
    if describes_nodes {
        args.output_format = OutputFormat::Yaml;
        args.indent = 4;
        args.tab = false;
        args.unwrap_scalar = None;
        args.raw_output = false;
        args.nul_output = false;
        args.ascii_output = false;
        args.color_output = false;
        args.monochrome_output = true;
        args.sort_keys = false;
        args.pretty_print = false;
        args.yaml_compact_seq_indent = false;
        args.no_doc = true;
        // yq would write the description over the file under `-i` and name split files from it, so
        // these are refused, with the routes that read their input as something other than nodes.
        for (given, flag) in [
            (args.inplace, "--inplace"),
            (args.split_exp.is_some(), "--split-exp"),
            (args.slurp, "--slurp"),
            (args.raw_input, "--raw-input"),
        ] {
            if given {
                anyhow::bail!("--debug-node-info cannot be used with {flag}");
            }
        }
        // The other input formats are rewritten as YAML before they are read, so their nodes'
        // positions and styles are not the input's.
        if string_format.is_some() {
            anyhow::bail!("--debug-node-info reads only YAML and JSON input");
        }
    }

    // `--unwrapScalar` as yq resolves it (#7093): its own value when given, else true for YAML and
    // properties output and false for every other. `raw_output` is the "given as true" the output
    // routes read; a `false` that names the default is the default, and the one that is not (YAML,
    // where a top-level scalar then prints as a node with its style and comments) is recorded in
    // limitations.md.
    let unwrap_scalar = args.unwrap_scalar.unwrap_or(matches!(
        args.output_format,
        OutputFormat::Yaml | OutputFormat::Props
    ));
    args.raw_output = args.unwrap_scalar == Some(true);

    // #6850: `-o=props|shell|csv|tsv|base64|uri` is the run's results through that format's
    // encoder, printed raw. The program is wrapped below, once it is parsed; from here on the run
    // is a YAML-output run with `-r`.
    // yq reads the separator as a Go `char`: one byte, checked while it parses the flags (#6922).
    let csv_separator = match args.csv_separator.as_bytes() {
        [byte] => char::from(*byte),
        other => anyhow::bail!(
            "invalid argument \"{0}\" for \"--csv-separator\" flag: [{0}] is not a valid character. Must be length 1 was {1}",
            args.csv_separator,
            other.len()
        ),
    };
    CSV_SEPARATOR.store(csv_separator as u8, std::sync::atomic::Ordering::SeqCst); // #6925
                                                                                   // #6922: yq's `@props` and `@csv` operators read the same flags as `-o=props` and `-o=csv`.
    jq::set_yq_encoder_prefs(jq::YqEncoderPrefs {
        properties_separator: args.properties_separator.clone(),
        properties_array_brackets: args.properties_array_brackets,
        csv_separator,
        unwrap_scalar,
        reads_toml: string_format == Some(TranscodedInput::Toml),
        indent: encoder_indent,
        // `to_xml` indents by two whatever `-I` says, as yq's does.
        xml: XmlOptions {
            indent: 2,
            attribute_prefix: args.xml_attribute_prefix.clone(),
            content_name: args.xml_content_name.clone(),
            proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
            directive_name: args.xml_directive_name.clone(),
            empty_null: string_format == Some(TranscodedInput::Xml),
        },
    });
    jq::set_yq_text_decoder(yq_text_decoder); // #6998

    let output_encoder = match args.output_format {
        OutputFormat::Props => Some(YqOutputEncoder::Props {
            separator: args.properties_separator.clone(),
            array_brackets: args.properties_array_brackets,
            unwrap: unwrap_scalar,
        }),
        OutputFormat::Shell => Some(YqOutputEncoder::Shell(
            args.shell_key_separator.clone(),
            unwrap_scalar,
        )),
        OutputFormat::Csv => Some(YqOutputEncoder::Csv(csv_separator)),
        OutputFormat::Tsv => Some(YqOutputEncoder::Tsv),
        OutputFormat::Base64 => Some(YqOutputEncoder::Base64),
        OutputFormat::Uri => Some(YqOutputEncoder::Uri),
        OutputFormat::Lua => Some(YqOutputEncoder::Lua(Box::new(LuaOptions {
            prefix: unescape_lua_option(&args.lua_prefix),
            suffix: unescape_lua_option(&args.lua_suffix),
            unquoted: args.lua_unquoted,
            globals: args.lua_globals,
        }))),
        OutputFormat::Ini => Some(YqOutputEncoder::Ini),
        // A run that read TOML has its comments on the value nodes the encoder reads: the read wrote them there
        // (#7170), so they are the value nodes' own.
        OutputFormat::Toml => Some(YqOutputEncoder::Toml(
            if string_format == Some(TranscodedInput::Toml) {
                TomlCommentSource::Toml
            } else {
                TomlCommentSource::Yaml
            },
        )),
        OutputFormat::Kyaml => Some(YqOutputEncoder::Kyaml(
            usize::from(args.indent),
            args.unwrap_scalar == Some(true),
            !args.no_doc,
        )),
        OutputFormat::Xml => Some(YqOutputEncoder::Xml(Box::new(XmlOptions {
            indent: usize::from(args.indent),
            attribute_prefix: args.xml_attribute_prefix.clone(),
            content_name: args.xml_content_name.clone(),
            proc_inst_prefix: args.xml_proc_inst_prefix.clone(),
            directive_name: args.xml_directive_name.clone(),
            empty_null: string_format == Some(TranscodedInput::Xml),
        }))),
        OutputFormat::Yaml | OutputFormat::Json | OutputFormat::Auto => None,
    };
    // #7093: YAML output with `--unwrapScalar=false` prints a scalar result as a node.
    WRAP_SCALARS.store(
        args.unwrap_scalar == Some(false)
            && output_encoder.is_none()
            && args.output_format == OutputFormat::Yaml,
        std::sync::atomic::Ordering::SeqCst,
    );
    // #8520: ADR-0018 rule 4(a) — under `-i` / `ea -i` with the default `--unwrapScalar` (not
    // given explicitly on the CLI), YAML or JSON input, and plain YAML output (not `-0`), a file
    // that emitted at least one top-level string result is checked with `YamlIndex::build_yq`
    // before writing; if it does not read back, it is re-rendered as `--unwrapScalar=false` would
    // (and refused if that still fails).
    let check_inplace_yaml_readback = args.inplace
        && args.unwrap_scalar.is_none()
        && string_format.is_none()
        && !args.raw_input
        && !args.nul_output
        && output_encoder.is_none()
        && args.output_format == OutputFormat::Yaml;
    NO_DOC.store(args.no_doc, std::sync::atomic::Ordering::SeqCst);
    // #7028: `--split-exp` names its files by the format the user asked for, which the rewrite to a
    // YAML-output run below hides for every encoder format.
    let split_exp_format = args.output_format;
    if output_encoder.is_some() {
        // Every encoder but KYAML's writes its own line ends (or none), so nothing is added after a result.
        // KYAML leaves the line end to the printer and keeps YAML's `---` between documents, which `-N`
        // removes as it does for YAML.
        // #6923: `-e` reads the value each encode saw, so start from a clean cell.
        jq::reset_output_encoder_truthy();
        let kyaml = args.output_format == OutputFormat::Kyaml;
        let kyaml_output = match (kyaml, args.unwrap_scalar) {
            (false, _) => 0,
            (true, Some(true)) => KYAML_UNWRAPPED,
            (true, _) => KYAML_QUOTED,
        };
        KYAML_OUTPUT.store(kyaml_output, std::sync::atomic::Ordering::SeqCst);
        args.no_doc = args.no_doc || !kyaml;
        args.output_encoder_joins = !kyaml;
        args.output_format = OutputFormat::Yaml;
        args.raw_output = true;
    }

    // Handle --version
    if args.version {
        println!("succinctly-yq {}", env!("CARGO_PKG_VERSION"));
        return Ok(exit_codes::SUCCESS);
    }

    // Handle --build-configuration
    if args.build_configuration {
        output::print_build_configuration("yq");
        return Ok(exit_codes::SUCCESS);
    }

    // Get the filter expression
    let filter_str = if let Some(ref path) = args.from_file {
        // yq reads the file with every CRLF turned into LF (even inside a string literal) and
        // nothing else touched: a lone CR stays and is refused as whitespace (#5616).
        let text = std::fs::read_to_string(path)
            .with_context(|| format!("failed to read filter file: {}", path.display()))?;
        if text.contains('\r') {
            text.replace("\r\n", "\n")
        } else {
            text
        }
    } else if let Some(ref expression) = args.expression {
        // #7025: `--expression` is the filter, and an empty one is the identity, as in yq.
        if expression.is_empty() {
            ".".to_string()
        } else {
            expression.clone()
        }
    } else {
        args.filter.clone().unwrap_or_else(|| ".".to_string())
    };

    // Get input files (with --from-file, the filter positional is an input file)
    let input_files = get_input_files(&args);

    // #7027: yq refuses files beside `-n` (`yq -n . d.yaml`), where this ignored them.
    if args.null_input && !input_files.is_empty() {
        anyhow::bail!("cannot pass files in when using null-input flag");
    }

    // #2648: `filename` reads the file's name as it was given on the command
    // line; with no file argument the input is stdin, which real yq names `-`.
    // `-n` reads nothing, so it has no file to name. Held for the whole run:
    // each per-file loop below picks its own entry.
    EMPTY_DOCUMENT_RUN.with(|run| run.set(false));
    NO_WRAPPED_EMPTY_LINE.with(|cell| cell.set(false));
    let _file_names_scope = jq::enter_file_names_scope(if args.null_input {
        Vec::new()
    } else if input_files.is_empty() {
        vec!["-".to_string()]
    } else {
        input_files.clone()
    });

    // Validate flag compatibility
    if args.document.is_some() && args.raw_input {
        anyhow::bail!("--doc and --raw-input are incompatible");
    }

    if args.front_matter.is_some() {
        if args.document.is_some() {
            anyhow::bail!("--front-matter and --doc are incompatible");
        }
        if args.null_input {
            anyhow::bail!("--front-matter and --null-input are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--front-matter and --raw-input are incompatible");
        }
        if args.input_format == InputFormat::Json || string_format.is_some() {
            // Front matter is YAML by definition (the `---`-fenced header),
            // so `apply_front_matter` always forces `InputFormat::Yaml` once
            // a mode is set -- reject an explicit, contradictory
            // `--input-format json` instead of silently overriding it. A
            // transcoded format is read as JSON or YAML by now and is named as given (#6925).
            let given = string_format.map_or("json", TranscodedInput::name);
            anyhow::bail!("--front-matter and --input-format {given} are incompatible");
        }
        if args.front_matter == Some(FrontMatterMode::Extract) && args.inplace {
            // `extract` never captures a body to reattach (only `process`
            // does, see `apply_front_matter`), so `--inplace` would
            // overwrite the file with just the transformed front matter,
            // silently discarding everything after the closing fence.
            anyhow::bail!(
                "--front-matter=extract and --inplace are incompatible (would discard the file's body); use --front-matter=process instead"
            );
        }
        if args.front_matter == Some(FrontMatterMode::Process) {
            if args.slurp {
                anyhow::bail!("--front-matter=process and --slurp are incompatible");
            }
            // Only explicit `Json` is rejected now (#1493): front-matter
            // content is always forced to `InputFormat::Yaml`
            // (`apply_front_matter`), so `Auto` always resolves to `Yaml`
            // here too (`Self::for_source`) -- accepting it is no longer
            // the "silently slips through and wraps a JSON body in `---`
            // fences" bug this guard was written to close, since `Auto`
            // can no longer resolve to anything but `Yaml` in this
            // specific context.
            if args.output_format == OutputFormat::Json {
                anyhow::bail!(
                    "--front-matter=process requires YAML output (got -o/--output-format json)"
                );
            }
        }
    }

    if args.split_exp.is_some() {
        if args.slurp {
            anyhow::bail!("--split-exp and --slurp are incompatible");
        }
        if args.inplace {
            anyhow::bail!("--split-exp and --inplace are incompatible");
        }
        if args.raw_input {
            anyhow::bail!("--split-exp with --raw-input is not yet supported");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--split-exp and --front-matter are incompatible");
        }
    }

    if args.eval_all && args.inplace {
        // #7042: yq reads `-` as stdin, which has no file to write back to; refused before anything
        // is read, as the other `-i` routes do (#4367).
        if get_input_files(&args)
            .iter()
            .any(|file| is_stdin_file_argument(Path::new(file)))
        {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }
    }
    if args.eval_all {
        if args.slurp {
            anyhow::bail!(
                "--eval-all and --slurp are incompatible: both combine inputs into a single evaluation"
            );
        }
        if args.raw_input {
            anyhow::bail!("--eval-all and --raw-input are incompatible");
        }
        if args.front_matter.is_some() {
            anyhow::bail!("--eval-all and --front-matter are incompatible");
        }
    }

    // #7052: `-n` evaluates against yq's empty node, which is what an input holding no document
    // reads as; the run is the one `printf '' | yq` is, whose empty document prints, serializes and
    // compares as yq's does (`yq -n .` is a blank line, `[.]` is `-`).
    NULL_INPUT_IS_EMPTY_STDIN.store(args.null_input, std::sync::atomic::Ordering::SeqCst);
    if args.null_input {
        args.null_input = false;
        args.raw_input = false;
        // yq's `-n` reads nothing, so `-p` has no input to read as (`yq -n -p=csv .` is a blank line).
        args.input_format = InputFormat::Yaml;
        TRANSCODED_INPUT.store(
            TranscodedInput::code(None),
            std::sync::atomic::Ordering::SeqCst,
        );
    }

    JQ_EXTENSION_KEYS.store(args.jq_extensions, std::sync::atomic::Ordering::Relaxed);
    // Parse the jq program (use Yq mode for extended identifier syntax like kebab-case)
    let mut program = jq::parse_program_with_mode_and_extensions(
        &filter_str,
        jq::ParserMode::Yq,
        args.jq_extensions,
    )
    .map_err(|e| anyhow::anyhow!("parse error: {e}"))?;
    // #9406: that layout holds a value's comment at its key, where a write to the value's own
    // (`.. head_comment = ""`) does not reach it. Comment reads consult the TOML decoder's
    // comment tree directly (#9494), so only comment writes take the layout off.
    let writes_a_comment = split_exp_format == OutputFormat::Props
        && jq::walk::any_subexpr(&program.expr, &mut |e| {
            matches!(
                e,
                Expr::MetaAssign {
                    slot: jq::MetaSlot::HeadComment
                        | jq::MetaSlot::LineComment
                        | jq::MetaSlot::FootComment
                        | jq::MetaSlot::Comments,
                    ..
                }
            )
        });
    if writes_a_comment {
        TOML_OUTPUT.store(false, std::sync::atomic::Ordering::SeqCst);
    }
    // #8125: yq's `~` and container keys are nodes a string key only prints like, so they are
    // read as keys only in a filter that reads and builds, where nothing but the printer sees
    // them. `--split-exp` reads each result.
    let keys_print_as_yq = args.split_exp.is_none()
        && jq::walk::yq_only_reads_and_builds(&program.expr)
        && jq::walk::yq_computed_keys_reach_output(&program.expr);
    // A container key prints as `""` in JSON only: yq's YAML holds the container itself. Not
    // under `ea`, which binds over all documents at once in yq, nor under `-i`. And only over
    // YAML or JSON, by `-p` or by every file's extension: another decoder's collections can
    // carry the text `null` as yq's keys.
    let reads_yaml_or_json = string_format.is_none()
        && (args.input_format != InputFormat::Auto
            || get_input_files(&args).iter().all(|file| {
                TranscodedInput::for_run(InputFormat::Auto, std::slice::from_ref(file)).is_none()
            }));
    jq::set_yq_container_keys(
        keys_print_as_yq
            && args.output_format == OutputFormat::Json
            && !args.eval_all
            && !args.inplace
            && reads_yaml_or_json
            && jq::walk::yq_container_keys_print_empty(&program.expr),
    );
    // Parsed once already, so this second reading of the same text cannot fail. A key spelled
    // `Null` or `NULL` (#8182) is read the same way as one spelled `~`.
    let spells_a_null = filter_str.contains('~')
        || filter_str
            .as_bytes()
            .windows(4)
            .any(|word| word != b"null" && word.eq_ignore_ascii_case(b"null"));
    if keys_print_as_yq && spells_a_null {
        if let Ok(spelled) =
            jq::parse_program_spelling_yq_tilde_keys(&filter_str, args.jq_extensions)
        {
            program = spelled;
        }
    }

    // #8162: whether an empty XML input is a document in this run, decided before any is read.
    let xml_null_is_document = string_format == Some(TranscodedInput::Xml)
        && reads_xml_null_document(&args, &program.expr);
    XML_NULL_IS_DOCUMENT.store(xml_null_is_document, std::sync::atomic::Ordering::SeqCst);
    // Every document of such a run's `--eval-all` list is one yq reads, a `null` one included.
    let _documents_read = xml_null_is_document.then(jq::enter_every_document_read_scope);

    // Parse variables
    let context = parse_variables(&args)?;

    // Substitute named variables (--arg/--argjson) and the $ARGS special
    // variable into the expression AST before evaluating, mirroring the jq
    // runner (see jq_runner.rs). Without this, filter references like `$g`
    // error as "undefined variable" even though the values were parsed (#284).
    //
    // #7616: yq has no `$ARGS` (`yq -n '[$ARGS] | length'` is `0`, as for any unbound name), so it
    // is bound only under `--jq-extensions`; without the flag it is an ordinary variable name, like
    // `$ENV` (`dollar_var_expr` in `parser.rs`).
    let args_value = build_args_var(&context);
    let mut all_vars: Vec<(&str, &OwnedValue)> =
        context.named.iter().map(|(k, v)| (k.as_str(), v)).collect();
    if args.jq_extensions {
        all_vars.push(("ARGS", &args_value));
    }
    // #9086: asked before a variable is spliced in below, for the whole run.
    let _setpath_uncounted = jq::enter_yq_setpath_uncounted_scope(&program.expr);
    program.expr = jq::substitute_vars_yq(&program.expr, all_vars.iter().copied());

    // #1473: same compile-time function resolution the jq runner does, before
    // any document is read.
    //
    // Real yq has no `def` at all — its lexer rejects `def f: 42; f` outright
    // (`invalid input text`, verified against v4.53.3) — so succinctly's `def`
    // support is an extension here and ADR-0018's reference-fidelity rule sets
    // no expectation to match. Rejecting an unresolvable call up front is the
    // directionally yq-ish answer anyway, since yq rejects an unknown
    // identifier at lex time; the wording and exit code stay yq's own uniform
    // `Error: …` / 1, not jq's compile-error shape.
    //
    // No `ModuleLoader` here (yq has no module system), so unlike the jq
    // runner there is nothing that must run first; the only ordering
    // constraint is that `--jq-extensions` gating already happened, which it
    // did — a gated jq-only builtin is a *parse* error above, never a residual
    // `FuncCall` reaching this pass.
    //
    // Deliberately still the singular `resolve_func_calls` (first error only),
    // not `resolve_func_calls_all` (#2037): that split exists to match jq's
    // own `jq: N compile errors` count and per-call line numbers, and yq's
    // uniform `Error: …` wording has no count or per-call position to match
    // in the first place — real yq has no `def` at all (see above), so there
    // is no reference behaviour for "more than one unresolved call" to be
    // unfaithful to here. Reporting only the first is simply what this
    // extension has always done, not a shortcut #2037 introduced or one that
    // needs revisiting alongside it.
    if let Err(unresolved) = jq::resolve_func_calls_yq(&mut program.expr) {
        anyhow::bail!("{unresolved}");
    }
    // #9128: a pipe nested as an operand answers yq's empty-stage rule, outside a write too; asked of
    // the program as written, as the scope above is. Not under `--eval-all`, which hands the program
    // a list of nodes where a pipe of the scope's own runs once per node (`1 | .zz | (5 + 1)` over
    // two documents printed `6` twice, as yq prints it once), nor under `--split-exp`, whose name
    // expression runs with the scope open and is not the program checked.
    let _run_reemit = (!args.eval_all && args.split_exp.is_none() && args.split_exp_file.is_none())
        .then(|| jq::enter_yq_run_reemit_scope(&program.expr));
    // #8174: decided on the program as written, before the `-o` encoder is piped on.
    let _alias_refusal = jq::enter_alias_refusal_scope(Some(&program.expr));
    // #7154, #7180: decide once per run whether per-node yq origin tracking is observable.
    let _origin_tracking = jq::enter_yq_origin_tracking_scope(
        &program.expr,
        args.split_exp.is_some() || args.debug_node_info,
    );
    // #8181: `-e` reads a printed node by yq's rule when the program only navigates, decided before
    // the `-o` encoder is piped on. Under `-i`, not for an output other than YAML (whose text of `False` or `!foo false` is not yq's): there the
    // rule's extra matches would write files yq leaves, or text yq does not write.
    // Only `-e` reads it: a run without one pays nothing per result.
    if args.exit_status {
        jq::set_yq_node_match_rule(
            is_pure_navigation(&program.expr)
                && !(args.inplace
                    && (args.output_format != OutputFormat::Yaml || output_encoder.is_some())),
            args.inplace,
        );
        // #8219: `--eval-all` reads its documents through a rebuilt tree that keeps no alias and no
        // custom tag, so a slice there cannot tell a `!!null` node from an alias to one.
        jq::set_yq_slice_reads_node_tags(!args.eval_all);
    }
    // #9042: `-i` over several files is yq's plain run with its output written to the first file.
    // From here on it runs as the stdout run it is; [`run_yq`] writes the file. `--eval-all`
    // collects its own (#7042).
    if args.inplace && !args.eval_all && input_files.len() > 1 {
        // #4367: yq reads `-` as stdin, which has no file to write back to.
        if is_stdin_file_argument(Path::new(&input_files[0])) {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }
        args.inplace = false;
        KEPT_INPUTS.with(|kept| {
            kept.borrow_mut().get_or_insert_with(Vec::new);
        });
        *into_first_file = Some(IntoFirstFile {
            output: std::rc::Rc::default(),
            files: input_files.clone(),
            input_format: args.input_format,
            output_format: args.output_format,
            front_matter: args.front_matter,
            document: args.document,
            check_readback: check_inplace_yaml_readback,
            bodies_written: Vec::new(),
        });
    }
    // #7019: read before the #5450 fold below, which moves a navigation inside an array, and before
    // the `-o` encoder is piped on.
    let results_have_no_document =
        crate::cli::yq_result_document::results_have_no_document(&program.expr);
    // #2427: yq separates every result of a file after the first printed result's when each is a
    // node of its own document; a run over several files only (`-i` writes each file on its own).
    // Under `--eval-all` only a run rerouted to the per-document route does (#9066), which is
    // known once the documents are read: both flags below are settled there.
    let input_document_results =
        crate::cli::yq_result_document::results_are_input_documents(&program.expr);
    let files_share_output = !args.inplace && input_files.len() > 1 && input_document_results;
    // ADR-0030 P3b (#2427): a filter that is neither has its results' documents and files read one
    // by one as the evaluator hands them over (`results_with_origins`), for every document but the
    // first file's first, whose results are all of document 0 and file 0.
    // Not under `--doc`, succinctly's own flag, whose document prints as if it were the only one.
    let results_need_origins = !args.inplace
        && !args.null_input
        && args.document.is_none()
        && matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto)
        && !results_have_no_document
        && !input_document_results
        && !contains_split_doc(&program.expr);
    let printed_origins = PrintedOrigins::default();
    // The same for `--eval-all`, whose one evaluation hands its results over with their origins.
    // Its results interleave the documents (`.x, .x` is each document's `.x`, then each again), so
    // results that are all nodes of the input documents are read one by one too.
    let eval_all_origins = args.eval_all
        && !args.inplace
        && !args.null_input
        && args.document.is_none()
        && (args.split_exp.is_some()
            || matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto))
        && !results_have_no_document
        && !contains_split_doc(&program.expr);
    let mut eval_all_result_origins: Option<Vec<jq::ResultOrigin>> = None;
    let m2_file_index = Cell::new(0usize);
    // #5450: `.a | [.[] | key]` is `[.a[] | key]`, whose key nodes keep their presentation. Not under
    // `--eval-all`, where an array collects every document's results into one (#4380).
    if !args.eval_all {
        // #5429: `X | .` is `X`, and taking it as `X` takes `X`'s route: `[.[]] | .` streams its
        // nodes with their presentation as `[.[]]` does, instead of building each one's tree. Only
        // for YAML output, the one that prints presentation: JSON is printed faster from the
        // built value.
        if matches!(args.output_format, OutputFormat::Yaml | OutputFormat::Auto) {
            if let Some(stripped) = without_identity_tail(&program.expr) {
                program.expr = stripped;
            }
        }
        if let Some(folded) = fold_nav_into_key_array(&program.expr) {
            program.expr = folded;
        }
    }

    // #7036: `--split-exp` encodes each result after naming it, in `write_split_result`.
    let mut split_encoder: Option<YqOutputEncoder> = None;
    // #9259: the `-o` encoders whose route under `--eval-all` follows the filter as written, so that
    // it keeps comments. `xml` and `toml` write comments too but keep the list route: the document
    // route prints a marker line's comment for them where yq prints none.
    let encoder_piped = args.split_exp.is_none()
        && matches!(
            output_encoder,
            Some(
                YqOutputEncoder::Kyaml(..)
                    | YqOutputEncoder::Props { .. }
                    | YqOutputEncoder::Lua(_)
            )
        );
    if let Some(format) = output_encoder {
        if args.split_exp.is_some() {
            split_encoder = Some(format);
        } else {
            let encode = Expr::Format(FormatType::YqOutput(format));
            program.expr = Expr::Pipe(vec![program.expr, encode].into());
        }
    }
    let split_for_enc = split_encoder
        .as_ref()
        .is_some_and(|e| jq::yq_encoder_writes_comments(e) || jq::yq_encoder_reads_spelling(e));

    // #8059: named on the program as it is evaluated, which nothing changes from here on. A
    // `-o` encoder piped on above runs after the program's last stage, and so does a
    // `--split-exp`, which reads each result.
    let _tail_write = args
        .split_exp
        .is_none()
        .then(|| jq::enter_yq_tail_write_scope(&program.expr));

    // #7977 step 10: a program with a recursive `def` (a `--jq-extensions` program) runs on the
    // call machine, compiled in yq mode, when it takes it and the run writes nothing of a YAML
    // document but its values: JSON output of YAML or JSON input, one document at a time, not
    // written back. The machine's values are owned, and keep no comment, anchor, alias, tag or
    // style, which the shipped route writes back where its result is a node of the document, so
    // a YAML output would differ; it never runs there. Pinned on the program as it is evaluated,
    // which nothing changes from here on.
    let _call_machine_pin = (args.output_format == OutputFormat::Json
        && !args.inplace
        && !args.eval_all
        && args.split_exp.is_none()
        && args.front_matter.is_none()
        && reads_yaml_or_json)
        .then(|| {
            crate::cli::jq_runner::call_machine::configure_yq();
            jq::path_mode::pin_yq_route(&program.expr)
        });

    // Parse the --split-exp expression, if given, once up front, applying
    // the same --arg/--argjson/$ARGS substitution as the main filter --
    // otherwise a filename expression referencing `--arg`-provided values
    // (e.g. an output directory prefix) fails as an undefined variable even
    // though the same flag works for the main filter. `$index` is bound
    // separately, per output result (see `write_split_result`).
    let split_expr: Option<Expr> = args
        .split_exp
        .as_deref()
        .map(|s| {
            let mut expr = jq::parse_program_with_mode_and_extensions(
                s,
                jq::ParserMode::Yq,
                args.jq_extensions,
            )
            .map(|p| jq::substitute_vars_yq(&p.expr, all_vars.iter().copied()))
            .map_err(|e| anyhow::anyhow!("parse error in --split-exp expression: {e}"))?;
            // #1473: the filename expression is a second, independently parsed
            // program, so it needs its own resolution pass -- the main
            // filter's says nothing about it.
            if let Err(unresolved) = jq::resolve_func_calls_yq(&mut expr) {
                anyhow::bail!("{unresolved} in --split-exp expression");
            }
            Ok(expr)
        })
        .transpose()?;

    // Output configuration
    let mut output_config = OutputConfig::from_args(&args);
    // #7019: yq writes `---` only between results whose document index differs, and a result built
    // from a document's root or from nothing has index 0, as every other one of its kind does.
    // `-i` keeps the separators: without them a file of several documents is rewritten as one
    // (`length` over three becomes `3 3 3`, one string, when read back), which loses the documents
    // (ADR-0018: matching would corrupt the file; recorded in limitations.md).
    output_config.no_doc |= results_have_no_document && !args.inplace && into_first_file.is_none();
    // `-i` never writes ANSI to a file (#809), `--eval-all` included (#7042).
    if args.inplace || into_first_file.is_some() {
        output_config.use_color = false;
    }

    // Set up output
    let stdout = std::io::stdout();
    // `--eval-all --inplace` collects the results to write them to the first file (#7042), as
    // `-i` over several files does (#9042).
    let mut writer = LoudFlushWriter::new(match into_first_file {
        Some(plan) => OutSink::Shared(plan.output.clone()),
        None if args.eval_all && args.inplace => OutSink::Buffer(Vec::new()),
        None => OutSink::Stdout(stdout.lock()),
    });

    // yq --exit-status semantics: exit 1 unless some result is truthy.
    // Unlike jq (which inspects only the last output value), yq treats empty
    // output and all-falsy output alike as "no matches found".
    let mut any_truthy = false;

    // #1564: set by the default path / --split-exp when
    // `gather_input_sources` finds a later file that fails `--validate` --
    // rather than bailing immediately (losing the earlier files' already-
    // valid output, the bug this exists to fix), those two branches still
    // process/emit whatever passed and defer reporting the failure's exit
    // code until the shared tail below, after that output is written.
    let mut deferred_validate_exit_code: Option<i32> = None;

    // Uncaught evaluation errors. Evaluation continues past one, so the failure
    // is remembered here and turned into yq's exit 1 below (#355).
    let mut sink = ErrorSink::default();
    if args.on_error == Some(OnError::Continue) {
        sink.continue_past_program_errors();
    }
    // #1615: set when a streamed *identity* render was cut off part-way
    // through a document by a decode failure. Only the identity/P9 branches
    // can leave the output mid-document: they stream a container's structure
    // directly, so `a: 1\nb: ` is already written by the time the bad scalar
    // is reached, with no newline to close it. The *evaluated* branches
    // cannot -- `GenericResult`'s streamers report through `StreamStats`
    // without emitting a partial scalar, which is why an evaluated filter
    // still continues to the next document (#355) and only this flag stops
    // the loop. Declared here, before `stream_cursor!`, because a bare
    // identifier inside a `macro_rules!` resolves against definition-site
    // scope -- the same reason `sink` itself lives out here.
    // A `Cell`, not a plain `bool`: `stream_cursor!` expands in several
    // places where nothing downstream reads the flag (the `--inplace`
    // single-document arm has no loop to break out of), and a plain
    // assignment there is a dead store -- `unused_assignments` fires, which
    // `-D warnings` turns into a CI failure. `Cell::set` is a method call, so
    // the lint does not apply, and the flag stays one shared value.
    let stream_truncated = core::cell::Cell::new(false);
    // #8520: tracks whether the current `--inplace` M2-fast-path file emitted at least one
    // top-level string result so non-string edits skip `YamlIndex::build_yq` completely. Uses
    // `Cell` for the same reason as `stream_truncated` above.
    let stream_emitted_string = core::cell::Cell::new(false);

    // Check if expression contains split_doc - if so, each result is a separate document
    let has_split_doc = contains_split_doc(&program.expr);

    // #4380: `--eval-all` evaluates through the owned-value route, which
    // carries no `CommentTree`, so it drops every comment, anchor and style
    // even for `.`. For a filter real yq answers the same either way
    // (`eval_all_matches_per_document`) the run is rerouted through the plain
    // per-document route, which keeps all three -- once the owned-value route has
    // shown it would have succeeded. That evaluation is the contract being kept:
    // the bridge's nesting-depth, colliding-key and stray-comma refusals, a source
    // failing `--validate` ending the run before any output (#1564), and an
    // erroring document printing nothing at all, where the plain route would
    // print the documents before it. A run it fails hands its results and its
    // gathered sources on to the `--eval-all` branch below unchanged.
    //
    // Left on that branch regardless: JSON-sourced input (no comment or anchor to
    // keep, and the plain route spells `1e19` where `--eval-all` gives `1e+19`,
    // #2902).
    // `--eval-all` evaluates through the owned-value route, which runs no metadata pass: a
    // `tag =` there would be dropped without a word (#2796).
    if args.eval_all && writes_tag(&program.expr) {
        anyhow::bail!("tag = ... is not supported with --eval-all (#2796)");
    }
    let _tostring_style_run =
        (args.eval_all || args.slurp || args.raw_input).then(jq::tostring_style::enter);
    let mut eval_all_pregathered: Option<(Vec<GatheredSource>, Option<i32>)> = None;
    let mut eval_all_results: Option<Vec<OwnedValue>> = None;
    // #8506: how many documents the list route read, so its printer knows whether a `---` can mark a
    // change of document.
    let mut eval_all_document_count: Option<usize> = None;
    let mut eval_all_per_document = false;
    // ADR-0030 P2 (#5429): the presentation gate of the `--eval-all` evaluation, open from the
    // evaluation to the output of its results.
    let mut ea_presented: Option<ea_presentation::EaPresentation> = None;
    // The filter as written: an `-o` encoder piped on above is yq's printer, which takes no part
    // in how the filter runs over the documents (#9259). Not under `-i`, which stays on the list
    // route: that changes what is written over the input files, and is left to #4380.
    let filter_expr = match &program.expr {
        Expr::Pipe(stages) if encoder_piped && !args.inplace => &stages[0],
        expr => expr,
    };
    // #8234: a lone write whose right side is no literal answers each document on its own where
    // yq reads that right side in none of them (the documents are checked once read, below).
    let per_document_by_shape = eval_all_matches_per_document(filter_expr)
        || eval_all_metadata_write_per_document(filter_expr);
    // #8132: a lone key rename to a string answers each document on its own too, where the list
    // is not empty (checked once read, below).
    let key_rename = eval_all_key_rename_per_document(filter_expr);
    // #8054: or a `del()` of its own that selects by node metadata, which the owned value
    // answers with defaults and the per-document route resolves on each document's cursor.
    let by_shape = resolve_run_input_format(args.input_format, &input_files) == InputFormat::Yaml
        && (per_document_by_shape || key_rename || is_lone_write(filter_expr));
    // `-i` writes the one evaluation's results to the first file (#7042). With one file that is the
    // file the per-document route writes back, so a filter of a per-document shape takes the
    // rewrite too (#8748); with several files, or another filter, it never does. Every run without
    // `-i` is read here, whatever its filter, because a list that holds one null document takes
    // the plain route too (#5721, below); a run that does not hands its sources and its results on
    // to the `--eval-all` branch, which evaluates them the same way.
    let one_file_rewrite = input_files.len() == 1 && by_shape && per_document_by_shape;
    // The reports before any evaluation: `-i` keeps the file when one is added (#8748).
    let reports_before_eval_all = sink.report_count();
    if args.eval_all && (!args.inplace || one_file_rewrite) && !args.null_input {
        let gathered = gather_input_sources(
            &input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
            false,
        )?;
        if gathered.1.is_none() {
            // ADR-0030 P2 (#5429): the sources whose presentation the results may name keep the
            // index they are read through.
            let split_keep_all = split_expr.as_ref().is_some_and(split_reads_context);
            let presented_sources = ea_presentation::presented_sources(
                eval_all_presents(&args, &input_files) || split_for_enc,
                split_keep_all,
                &gathered.0,
            );
            let (all_docs, presented_indexes, alias_tables) =
                eval_all_documents_keeping(&gathered.0, args.document, &presented_sources, true)?;
            eval_all_document_count = Some(all_docs.len());
            // #8234: every document skips the right side, so none reads the list. A source with an
            // anchor or an alias keeps the list route: the write there follows the alias table,
            // which this check does not install (a byte scan, as `eval_all_documents_with_trees`).
            let source_has = |mark: u8| gathered.0.iter().any(|(bytes, ..)| bytes.contains(&mark));
            // #8132: a key rename keeps the list route over a source with an alias: renaming a key
            // inside an anchored node leaves the alias's copy with the old key on the document
            // route, where yq's alias follows the anchor.
            // #8497: a multi-document write with a computed index key reads its key across the
            // whole document list, so it stays on the list route rather than rerouting per doc.
            let multi_doc_computed_key = all_docs.len() > 1
                && jq::walk::any_subexpr(&program.expr, &mut |e| {
                    matches!(e, Expr::IndexExpr { .. })
                });
            let per_document_by_list = by_shape
                && (per_document_by_shape
                    || (key_rename && !all_docs.is_empty() && !source_has(b'*'))
                    || (!all_docs.is_empty()
                        && !multi_doc_computed_key
                        && !source_has(b'&')
                        && !source_has(b'*')
                        && all_docs
                            .iter()
                            .all(|(doc, ..)| jq::yq_unread_rhs_write(filter_expr, doc).is_some())));
            // #5721: yq evaluates a list of one document as it evaluates that document alone, so
            // the plain route's answer is `ea`'s whatever the filter. It is taken for a null
            // document, which is how the owned value reads an empty input (an empty stdin or
            // `-n`, an empty or comment-only file, a lone `---`, empty JSON or XML): only the plain
            // route spells it as yq does, as nothing (`[.]` is `-`, `select(true)` a blank line,
            // and a comment-only file prints its comments), where the owned value can only print
            // `null`. The list is not evaluated first, as it is for the shapes above: the filter
            // would run twice, and a `system` or `debug` in it act twice, for an answer the plain
            // route gives in any case, an error included.
            if matches!(
                all_docs.as_slice(),
                [(
                    OwnedValue::Null
                        | OwnedValue::SpelledScalar(succinctly::jq::ScalarKind::Null, _),
                    ..
                )]
            ) || (all_docs.len() == 1
                && !args.inplace
                && split_expr.is_none()
                && eval_all_presents(&args, &input_files)
                && gathered.0.len() == 1
                && gathered.0[0].1 == InputFormat::Yaml
                && reshape_presentation::is_key_listing_query(&program.expr))
            {
                eval_all_per_document = true;
            } else {
                let reported = sink.report_count();
                let _positions = source_positions::enter(&program.expr, &gathered.0);
                let _names = eval_all_names_scope();
                let _shared_nodes = eval_all_shared_nodes_scope(&program.expr, &gathered.0);
                let _unshared =
                    unshared_document_scope(&program.expr, || sources_share_no_node(&gathered.0));
                ea_presented = ea_presentation::enter(
                    &gathered.0,
                    presented_indexes,
                    &all_docs,
                    split_keep_all,
                );
                let (query_result, origins) = eval_documents_together_noting_origins(
                    &program.expr,
                    &all_docs,
                    eval_all_origins,
                    ea_presented.as_mut(),
                    alias_tables,
                );
                let results = query_result_to_owned_values(query_result, &mut sink);
                eval_all_result_origins = origins;
                if per_document_by_list
                    && sink.report_count() == reported
                    && sink.halted().is_none()
                {
                    eval_all_per_document = true;
                    ea_presented = None;
                } else {
                    eval_all_results = Some(results);
                }
            }
        }
        eval_all_pregathered = Some(gathered);
    }
    let per_document_output = !args.eval_all || eval_all_per_document;
    let results_are_input_documents = per_document_output && files_share_output;
    let per_result_origin = per_document_output && results_need_origins;

    // M2/M2.5 streaming fast path: navigation queries stream results
    // directly from the document cursor, skipping the OwnedValue DOM (and
    // its IndexMap, which cannot represent duplicate mapping keys — #442).
    // Compact output always qualified; indented (pretty) output now does
    // too, since both the YAML- and JSON-target streamers are indent-aware.
    // This avoids building OwnedValue DOM for:
    // - Identity: `.`
    // - Field access: `.field`
    // - Index access: `.[0]`
    // - Iteration: `.[]`
    // - Chained navigation: `.field[0].name`
    //
    // Supports both JSON and YAML output formats.
    let is_identity = matches!(program.expr, Expr::Identity);
    // #978: `args.input_format` is the *raw*, unresolved CLI flag - it's
    // `Auto` whenever the user relies on `.json`-extension detection
    // instead of typing `--input-format json` explicitly, which
    // `resolve_input_format` (used everywhere else JSON input is handled)
    // still correctly resolves to `Json`. `mark_json_sourced_indices`
    // below needs that same resolution, not the raw flag, or a bare
    // `succinctly yq '.' file.json` (arguably the more common way to hit
    // this than the explicit flag) would still leak the #978 bug back in.
    //
    // #978 originally disabled M2 streaming outright for JSON input here
    // (`is_m2_streamable` used to `&& !any_input_is_json`), trading away
    // M2's performance *and* its incidental duplicate-key preservation
    // (#996) to fix a real bug: neither M2 streamer discarded a JSON
    // number's own decimal-point/exponent spelling the way the DOM path's
    // `to_owned_canonicalizing_numbers` does (`1.50` stayed `1.50`, `1e2` became
    // `100.0` instead of real yq's `100`). #996 fixed that at the source
    // instead — `YamlIndex::mark_json_sourced` (set below, right after
    // each M2-path `YamlIndex::build` call) makes `src/yaml/light.rs`'s
    // streaming formatters canonicalize a `Float` the same way the DOM
    // path already does, so M2 no longer needs to be disabled for JSON
    // input at all: it now gets *both* correct numbers and duplicate-key
    // preservation, matching real yq on both counts.
    // #9447: a write inside `select(..)` changes the document that the streamed cursors cannot show.
    let writes_inside = jq::yq_writes_inside::<YqSemantics>(&program.expr);
    let is_m2_streamable = !writes_inside && can_use_m2_streaming_yq(&program.expr);
    // #3475: an array of the document's own nodes (`[.users[] | select(.age > 30)]`) streams from
    // their cursors too, to stdout: the DOM route copied the whole sequence into an owned value
    // and a comment tree first. `--inplace` and `--slurp` keep their own gates. `--sort-keys`
    // keeps the DOM route for every document: the two routes have not been compared under it
    // since the DOM route began sorting flow mappings (#9145).
    let streams_array_of_nodes = !args.sort_keys && is_array_of_nodes(&program.expr);
    // #8444: a slice alone (`.a[1:]`) streams as the sequence of the element nodes it covers, to
    // stdout, under the same conditions: the DOM route copied the slice and replayed its
    // elements' presentation. Each node is checked before the first byte, as for an array of
    // nodes, so the flag that asks for that check covers both.
    let streams_slice_of_nodes = !args.sort_keys && is_slice_of_nodes(&program.expr);
    let streams_nodes = !writes_inside && (streams_array_of_nodes || streams_slice_of_nodes);
    // #5283: a query that is itself a `,` of M2-streamable branches streams too. The evaluator
    // already answers one as the nodes its branches name (`eval_comma_generic`, #1361), and the
    // DOM route they used to take rebuilt each as an `IndexMap`, collapsing a duplicate mapping
    // key that yq prints (`., .b` on `a: 1 / a: 2`) and raising on a colliding undecodable key
    // that `.` echoes (#2645). Stdout only: the in-place and slurp gates keep theirs. `-C` (#808,
    // `ColorSink::Colored`) and `-0` (`NulCheckedSink`, one result at a time) stream like any other
    // query, so neither flag sends a comma back to the DOM route (#5414).
    let comma_branches = top_level_comma_branches(&program.expr).filter(|branches| {
        !writes_inside
            && branches
                .iter()
                .all(|branch| can_use_m2_streaming_yq(branch))
    });
    let is_m2_streamable_comma = comma_branches.is_some();
    // What each `stream_cursor!` evaluates and streams, in order: the branches of a streamed
    // comma, each as a query of its own (a node keeps what its cursor carries), else the query.
    let stream_branches: Vec<&Expr> = comma_branches.unwrap_or_else(|| vec![&program.expr]);
    let reorders_root_sequence = reorders_a_sequence(&program.expr);
    // #7099: `map`, `map_values` and `omit` over a scalar or null document stream the node itself,
    // which has no header of its own to keep.
    let scalar_document_head = reshape_presentation::carries_scalar_document_leading(&program.expr);
    // #6986: the navigation in front of a `NAV | map(f)`, whose result prints in flow when the node
    // it maps is a flow-style one.
    let map_read_nav = split_map_read(&program.expr).map(|(nav, _)| nav);
    // #2276 code review (found live against this exact binary, on top of
    // #2262): `any_input_is_json` -- the same run-wide boolean #978
    // introduced and #996 later removed from `is_m2_streamable` above --
    // is reintroduced here, narrower this time: it gates only
    // `can_inplace_json_fast_path`/`can_inplace_yaml_fast_path` and
    // `can_slurp_fast_path` below, not `is_m2_streamable` itself (so the
    // plain stdout M2 path, `can_json_fast_path`/`can_yaml_fast_path`, is
    // untouched -- see why below).
    //
    // Neither M2 fast-path streamer (nor `YamlIndex`'s underlying
    // flow-sequence/flow-mapping grammar, which legitimately allows a
    // trailing `,` -- unlike JSON's) validates for a malformed stray/
    // trailing `,` the way `#2262`'s now-fixed
    // `to_owned_canonicalizing_numbers_at_depth` (the `--slurp`/
    // `--eval-all`/`--inplace` DOM bridge) does. Confirmed live before
    // this fix, both destructive and non-destructive:
    // ```console
    // $ printf '[1,]' > f.json && succinctly yq -i --input-format json '.' f.json; cat f.json
    // - 1                                              # WRONG -- file rewritten with a "healed" value
    // $ echo '[1,]' | succinctly yq --slurp --input-format json -o json '.'
    // [[1]]                                             # WRONG -- exit 0, no error
    // ```
    // real yq (`-i`) refuses and leaves the file byte-for-byte untouched;
    // `eval-all -p json` similarly rejects the array case outright.
    //
    // `#2262`'s own fix reaches only the *DOM* bridge
    // (`to_owned_canonicalizing_numbers_at_depth`) -- reached by
    // `--slurp`/`--inplace` only when `can_slurp_fast_path`/
    // `can_inplace_fast_path` is `false`, confirmed live: declining the
    // fast path for `--inplace` already routes through `parse_input`
    // (this same function) via the `else` arm a few hundred lines below,
    // and `--slurp`'s own `else` arm does too -- both correctly reject a
    // malformed document today when forced onto that arm by a
    // non-M2-streamable filter (`. + []`, `.[0]`). Declining the *fast*
    // path specifically for JSON-sourced input therefore closes this gap
    // completely for both, with no further changes needed to either
    // `else` arm.
    //
    // The plain stdout path (`can_json_fast_path`/`can_yaml_fast_path`)
    // is deliberately NOT gated by this: its own `else` arm is
    // `evaluate_yaml_direct_filtered` (`#1398`'s cursor-native evaluator,
    // used for every ordinary `succinctly yq --input-format json` filter
    // regardless of M2 eligibility, not just non-m2-streamable ones) --
    // which routes JSON through the identical `YamlIndex`/
    // `mark_json_sourced` flow-grammar path and has the *same* gap
    // (confirmed live: `succinctly yq --input-format json -o json '.[0]'`
    // on `[1,]` also wrongly returns `1` at exit 0, with no `--slurp`/
    // `--inplace` involved at all). Declining `can_json_fast_path`/
    // `can_yaml_fast_path` here would cost M2's performance for JSON
    // input with zero correctness gain, since the fallback shares the
    // identical validation gap -- a real, pre-existing issue, broader
    // than and independent of `#2276`'s `--slurp`/`--inplace` finding,
    // filed separately rather than folded in here.
    //
    // Since #4394 this is a property of the run's *decoder*, which real yq picks
    // from the first file's extension for every file, so there is no mixed-format
    // run left for a run-wide boolean to be conservative about: `a.yaml b.json`
    // is all YAML (and keeps the fast paths), `b.json a.yaml` is all JSON (and
    // fails on the YAML file). The collateral cost this comment used to spell
    // out -- a JSON file anywhere in a `-i` run collapsing a YAML file's
    // duplicate keys -- now arises only for a JSON *first* file, where yq has the
    // same decoder; pinned by
    // `test_yq_inplace_mixed_yaml_json_files_keeps_yaml_duplicate_keys_2276`.
    // One decoder serves the whole run (#4394), so this is a property of the
    // first file, not an `any` over all of them.
    let any_input_is_json =
        resolve_run_input_format(args.input_format, &input_files) == InputFormat::Json;
    // #2276 review: one shared term for the three JSON-declining gates
    // below (`can_inplace_json_fast_path`/`can_inplace_yaml_fast_path`/
    // `can_slurp_fast_path`) to `&&` in, rather than `&& !any_input_is_json`
    // copy-pasted into each one separately -- this crate's own "duplicated
    // predicates diverge silently" lesson (#106: three copies of one
    // predicate, one of them quadratic) applies just as much to a boolean
    // gate as to an algorithm: a future change to what "safe for this fast
    // path" means only needs one edit here instead of three kept in sync
    // by hand. Positively named (unlike `any_input_is_json` itself, which
    // reads naturally as `!any_input_is_json` at its own two other call
    // sites -- `is_m2_streamable`'s doc comment and `mark_json_sourced`'s
    // conditionals -- but awkwardly as a double negative at every gate
    // below).
    let fast_path_json_comma_safe = !any_input_is_json;
    // pretty_print isn't implemented by the cursor streamers, so it still
    // falls back to the DOM path, unchanged, rather than silently ignoring
    // the flag the way compact mode already does today. `sort_keys` and
    // `tab` (#733) are implemented directly by the cursor/lazy streamers —
    // see `IndentSpec` and the `sort_keys` parameter threaded through
    // `DocumentCursor::stream_json`/`stream_yaml` and `GenericResult::
    // stream_json`/`stream_yaml` — so routing them through the DOM would
    // needlessly reintroduce #442's duplicate-mapping-key collapse
    // (`OwnedValue::Object`'s `IndexMap` cannot represent duplicate keys).
    // pretty_print's DOM-path rendering is currently indistinguishable from
    // the default (style preservation doesn't exist yet — #707); routing it
    // through DOM now gives it a single seam to implement real
    // style-clearing against once #707 lands (#705).
    //
    // `can_stream_pretty_or_colored` gates every M2 fast path below,
    // stdout, `--slurp`, and `--inplace` alike: color, when requested, is
    // handled by `stream_maybe_colored` running the (still
    // duplicate-key-safe) cursor-streamed output through the existing
    // `colorize_yaml`/`colorize_json` re-lexers as it is written (#808),
    // rather than falling back to the DOM/IndexMap path that would collapse
    // duplicate mapping keys (#442, #748, #809).
    // `-c` (#7025) is written by the DOM emitter alone: none of the cursor streamers knows a
    // sequence indented by less than a whole step, so a `-c` run builds the document where the
    // same filter streams it. The name says what the gate was written for; this is the second
    // flag that keeps a run off the streamers.
    let can_stream_pretty_or_colored = !args.pretty_print
        && !node_info::enabled()
        && !args.yaml_compact_seq_indent
        && !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst);
    // `--ascii-output` no longer appears here (#1700). It used to gate the
    // whole disjunction (#1693) because no M2 JSON streamer could escape
    // non-ASCII, leaving the DOM path (`output_value`) as the only correct
    // renderer -- which cost the flag its duplicate mapping keys, since an
    // `OwnedValue::Object`'s `IndexMap` cannot represent them (#442/#748/
    // #809). That was a real, shipped data loss (`{"a":1,"a":2}` rendered
    // as `{"a":2}`), not merely a slower path.
    //
    // The escaping now happens at the sink instead, via `json_ascii!` at
    // every JSON write route in this file, so the streamers stay untouched
    // and `--ascii-output` keeps correct escaping and duplicate-key safety
    // at once. #1700 itself proposed threading an `ascii` flag into the
    // streamers; the sink adapter is sound for a stronger reason than any
    // such flag would be -- outside a string literal JSON's grammar admits
    // only ASCII, so every non-ASCII character in the stream is string
    // content by construction. See `AsciiEscapeWriter` (`src/jq/escape.rs`)
    // for that argument in full, and for why it also leaves
    // the streaming string writer's SIMD scan (`write_json_body_yq`'s,
    // #2663) compiled exactly as before.
    //
    // Extracted into one local (rather than repeating the expression at
    // `can_json_fast_path`, `can_inplace_json_fast_path`, and
    // `can_slurp_fast_path`'s JSON arm) per /code-review on #1693's own PR:
    // `can_slurp_fast_path` originally diverged from this exact predicate
    // because #1577 copied it by hand instead of sharing it.
    // `!output_config.raw_output` (#1715): none of the M2 JSON streamers
    // consult `raw_output` at all, so `-r` (which sets it, see
    // `OutputConfig::from_args`; `-0` and `-j` do not, #1996, #1731) fails to strip JSON string
    // quoting on this path -- unlike the DOM path's `output_value`, whose
    // `if config.raw_output { if let OwnedValue::String(s) = value ... }`
    // arm handles it correctly. Excluded from fast-path eligibility here
    // rather than fixed inside the streamers themselves: the real fix needs
    // `GenericResult::stream_json`/`YamlCursor::stream_json` to special-case
    // a lone string value the same way, which is nontrivial for the
    // multi-result evaluated case (`stream_json` owns the whole per-value
    // streaming+separator logic internally) -- this is the low-risk
    // direction the issue itself names, giving up the fast path's
    // performance advantage only for this one flag combination rather than
    // risk a wrong fix to the streamers. Same reasoning YAML never needed:
    // YAML's own scalar rendering is already unquoted by default (`-r`-like
    // even without `-r`), so `can_yaml_fast_path` never had this gap.
    let can_stream_json_output_style =
        !output_config.raw_output && (output_config.compact || can_stream_pretty_or_colored);
    let can_json_fast_path = (is_m2_streamable || streams_nodes || is_m2_streamable_comma)
        && can_stream_json_output_style
        && output_config.output_format == OutputFormat::Json
        && !args.null_input
        && !args.raw_input
        && !args.slurp
        && !args.inplace
        && args.front_matter.is_none()
        && split_expr.is_none()
        && !args.eval_all
        && context.named.is_empty();
    // #2606: unlike the JSON gate above, this one never OR's in
    // `output_config.compact` -- `-I0` no longer means "compact" for YAML
    // (it means 4-space indent, matching real yq's own go-yaml dependency),
    // so `can_stream_pretty_or_colored` (`!args.pretty_print`) alone
    // decides: `-P` always forces the DOM/style-clearing path regardless of
    // `-I`, and everything else still takes the fast path. Before this,
    // `-I0 -P` wrongly stayed on the fast path (`compact` was true), so
    // `-P` never reached its own style-clearing DOM route when combined
    // with `-I0` -- confirmed live, `-I0 -P` on flow-style input left it
    // as flow instead of expanding to block style the way real yq does.
    let can_yaml_fast_path = (is_m2_streamable || streams_nodes || is_m2_streamable_comma)
        && can_stream_pretty_or_colored
        && output_config.output_format == OutputFormat::Yaml
        && !args.null_input
        && !args.raw_input
        && !args.slurp
        && !args.inplace
        && args.front_matter.is_none()
        && split_expr.is_none()
        && !args.eval_all
        && context.named.is_empty();
    let can_fast_path = can_json_fast_path || can_yaml_fast_path;

    // `--inplace`'s own copy of the M2 gate (#478): identical conditions to
    // `can_json_fast_path`/`can_yaml_fast_path` above, but requiring
    // `args.inplace` instead of excluding it. Kept as a separate pair rather
    // than folding into the gate above because inplace output targets a
    // per-file buffer (then `fs::write`), not the shared stdout `writer`
    // the block below uses — the two loops have different write targets and
    // per-file `---` separator resets, so they stay as distinct branches
    // that happen to share the same underlying `stream_cursor!` macro. Color
    // no longer excludes the fast path here (#809): the inplace write loop
    // below passes `false` as `stream_cursor!`'s `$use_color` argument (and
    // shadows `output_config.use_color` to `false` for its own DOM-branch
    // writes), so `-C` reaching the fast path still never writes ANSI to
    // disk, but no longer forces a fallback to the duplicate-key-collapsing
    // DOM path either.
    // Shares `can_json_fast_path`'s `can_stream_json_output_style` above.
    //
    // `fast_path_json_comma_safe` (#2276, see its own doc comment above):
    // unlike `can_json_fast_path`/`can_yaml_fast_path`, this gate's `else`
    // arm is `parse_input_m2_parity` -- the DOM bridge #2262 fixed, now
    // depth-checked to match too (#2276 review) -- so declining it for
    // JSON-sourced input actually closes the comma-gap validation hole
    // rather than just moving it to an equally-unvalidated fallback.
    let can_inplace_json_fast_path = is_m2_streamable
        && fast_path_json_comma_safe
        && can_stream_json_output_style
        && output_config.output_format == OutputFormat::Json
        && !args.null_input
        && !args.raw_input
        && args.inplace
        && args.front_matter.is_none()
        && context.named.is_empty();
    // #2606: same reasoning as `can_yaml_fast_path` above -- `-I0` no
    // longer implies "compact" for YAML.
    let can_inplace_yaml_fast_path = is_m2_streamable
        && fast_path_json_comma_safe
        && can_stream_pretty_or_colored
        && output_config.output_format == OutputFormat::Yaml
        && !args.null_input
        && !args.raw_input
        && args.inplace
        && args.front_matter.is_none()
        && context.named.is_empty();
    let can_inplace_fast_path = can_inplace_json_fast_path || can_inplace_yaml_fast_path;

    // `--slurp`'s fast path (#478, extended to `-o=json` by #1577) is
    // narrower than the two gates above: scoped to plain identity only
    // (`is_identity`, not the broader `is_m2_streamable` set), since a
    // non-trivial filter over the slurped array needs real evaluation.
    // Color no longer excludes this gate either (#809): the call site wraps
    // `stream_yaml_sequence`/`stream_json_sequence` in `stream_maybe_colored`,
    // same as the stdout/inplace paths. Unlike the other gates above, this
    // one never OR's in `output_config.compact` for YAML -- preserved as-is
    // from before #1577.
    //
    // The JSON arm shares `can_json_fast_path`'s `can_stream_json_output_style`
    // above, which is what keeps all three JSON gates in step -- #1693 had to
    // fix each of them for `--ascii-output` separately before that local
    // existed, and #1700 then removed the flag from the predicate entirely
    // once the escaping moved to the sink. This route's own `json_ascii!`
    // wrap is on its `stream_json_sequence` call below.
    //
    // `fast_path_json_comma_safe` (#2276, see its own doc comment above):
    // same reasoning as `can_inplace_fast_path`'s identical addition --
    // this gate's `else` arm is `parse_input_m2_parity` too, so declining
    // here for JSON-sourced input actually closes the comma-gap hole.
    let can_slurp_fast_path = is_identity
        && fast_path_json_comma_safe
        && match output_config.output_format {
            OutputFormat::Json => can_stream_json_output_style,
            OutputFormat::Yaml => can_stream_pretty_or_colored,
            _ => false,
        }
        && !args.null_input
        && !args.raw_input
        && args.front_matter.is_none()
        && context.named.is_empty();

    // Indent width/unit for the fast path's streamers. YAML's width table
    // (`0 -> 4`, `1 -> 2`, `2..=9 -> n`, `>= 10 -> 2`; `--tab` always one
    // tab per level) is `IndentSpec::for_yaml`'s rule -- shared with
    // `OutputConfig::compute_indent_str`'s DOM-path equivalent above,
    // previously an independently hand-encoded copy of the identical
    // formula (#1685, #2606). JSON has no such table: `-I0` means
    // compact/flow and `-I1` genuinely means a literal 1-space step, for
    // both real yq and
    // succinctly today (verified live: `-I1 -o=json` indents 1/2/3 spaces
    // per level in real yq, not clamped) -- `--tab` still means one tab per
    // level regardless of format, so `json_indent` threads `args.tab`
    // through its own `unit` the same way `yaml_indent`'s does.
    let indent_unit: char = if args.tab { '\t' } else { ' ' };
    let yaml_indent = IndentSpec::for_yaml(args.indent, args.tab);
    let json_indent_spaces: usize = if args.tab { 1 } else { args.indent as usize };
    let json_indent = IndentSpec {
        width: json_indent_spaces,
        unit: indent_unit,
    };
    let sort_keys = args.sort_keys;

    // Helper macro to stream cursor results (avoiding closure borrow issues).
    // Defined here (rather than inside the `if can_fast_path` block below) so
    // both the stdout M2 path and `--inplace`'s fast path (#478) can reuse
    // it. `$is_yaml`/`$use_color` are threaded through explicitly rather than
    // closing over `can_yaml_fast_path`/`output_config.use_color` by name:
    // both of those differ per call site (`--inplace` always forces color
    // off, #809), and — unlike `yaml_doc_streamed`/`any_truthy`/`sink`,
    // which each call site's enclosing block declares fresh right before
    // invoking this macro — `output_config` already existed when this macro
    // was *defined*, so a `let output_config = ...` shadow introduced later,
    // at a given call site, is invisible to a bare (non-`$`) reference here:
    // `macro_rules!` resolves such free identifiers against whatever was in
    // scope at definition time, not at each expansion site. `$fragment:expr`
    // parameters don't have that problem — they always evaluate in the
    // caller's own scope — hence passing color as `$use_color:expr`.
    // `no_doc`/`nul_output` need the same `$fragment:expr`
    // treatment (#1699, #1701 code review), even though nothing currently
    // shadows either of them to a different value the way `--inplace` does for
    // `.use_color` (every `OutputConfig::for_source` copies both
    // through unchanged) -- a bare reference would only be safe by that
    // coincidence, and would silently read the wrong value the day
    // something *does* start varying one of them per source/file. Threaded
    // as one `$output_config:expr` (not three more individually-named bool
    // params) per repeated `/code-review` feedback on both issues: #1699
    // added one bool param this way, #1701 nearly added two more on top of
    // it, and every reviewer who looked at the growing positional-bool list
    // flagged the same risk -- a future call site transposing two same-typed
    // `bool` arguments compiles silently and inverts behavior. Reading the
    // three fields off one passed-by-caller-scope config value removes that
    // risk without losing the per-call-site-shadow safety `$use_color`
    // still needs its own parameter for (it, unlike these three, really is
    // overridden per call site).
    macro_rules! stream_cursor {
        ($cursor:expr, $writer:expr, $is_yaml:expr, $doc_streamed:expr, $use_color:expr, $output_config:expr) => {{
            let _tostring_style = (!is_identity).then(jq::tostring_style::enter);
            let terminator = terminator_from_config(&$output_config);
            if $is_yaml {
                // M2 YAML path: YAML output streaming
                if is_identity {
                    // P9 path: stream directly without evaluation.
                    // `stream_yaml_as_document` (not `stream_yaml`) since
                    // `$cursor` here is the whole document being
                    // redisplayed as itself - its own trailing comment,
                    // if any, must be kept (#710).
                    //
                    // #1709, #8522: defer `---` into `stream_maybe_colored`'s
                    // sink so a document that fails before writing any bytes
                    // (a NUL check under `-0` or a byte-0 decode failure)
                    // leaves no stray separator. An empty document that
                    // succeeds settles the separator at the end of the render
                    // closure below before its terminator is written.
                    let separator = Some(DocSeparatorArgs {
                        doc_streamed: $doc_streamed,
                        no_doc: $output_config.no_doc,
                        own_marker: DocumentCursor::prints_header_marker(&$cursor),
                    });
                    // No result ended here -- the terminator is written
                    // directly to `$writer` below, after the colorizer has
                    // closed its last span (#1708).
                    // #8201: under `--unwrapScalar=false` the empty scalar after the header is
                    // printed as a node, which ends a line of its own (see `NO_WRAPPED_EMPTY_LINE`).
                    let header_only = $cursor.is_header_only_document()
                        && (!WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst)
                            || NO_WRAPPED_EMPTY_LINE.with(Cell::get));
                    let rendered = stream_maybe_colored(
                        $writer,
                        $use_color,
                        terminator,
                        separator,
                        ColorSyntax::Yaml,
                        |out| {
                            $cursor.stream_yaml_as_document(out, yaml_indent, sort_keys)?;
                            // #5721: under `-0` the NUL replaces the header's line break.
                            if header_only && terminator == Terminator::Nul {
                                if let ColorSink::NulChecked(sink) = out {
                                    sink.drop_header_break();
                                }
                            }
                            out.settle_separator().map_err(StreamFailure::from)?;
                            Ok(())
                        },
                    )?;
                    // #1615: this identity/P9 branch skips evaluation, so it
                    // has no `StreamStats` to carry a diagnostic -- route the
                    // decode failure to the same sink the evaluated branch
                    // reaches via `absorb_stream_stats`.
                    if let Err(e) = rendered {
                        report_stream_decode_failure(&mut sink, &e);
                        stream_truncated.set(true);
                    } else {
                        // #2795 review: a header-only document's own
                        // verbatim header already ends in its own captured
                        // line break -- see `is_header_only_document`'s doc
                        // comment -- so adding this terminator on top would
                        // double-terminate it, printing a spurious blank
                        // line real yq never has.
                        if !header_only || terminator == Terminator::Nul {
                            terminator.write_io($writer)?;
                        }
                        // Streaming skips evaluation, so inspect the document
                        // value directly to keep `-e` falsy tracking (#178).
                        if args.exit_status {
                            // yq's `-e` rule (#8181); a document is never an alias.
                            any_truthy |= !$cursor.is_yq_no_match(true);
                        }
                        if check_inplace_yaml_readback
                            && !stream_emitted_string.get()
                            && document_value_is_string(&$cursor.value())
                        {
                            stream_emitted_string.set(true);
                        }
                    }
                } else {
                    // M2 YAML path: evaluate and stream YAML results
                    //
                    // Collapsed via `discard_yq_partial_prefix` (#2392)
                    // immediately, before `produces_output()` below is ever
                    // consulted -- a `Partial(_, Break)` must answer `false`
                    // there just like a bare `Break` already does, not the
                    // unconditional `true` a raw `Partial` would give.
                    // #5283: a streamed comma is its branches, one `stream_cursor!` result each; only the
                    // first that produces output may write the document's `---`.
                    let mut doc_has_output = false;
                    let errors_before = sink.program_error_count();
                    // #2427: yq's printer separates results by their own document and file.
                    let per_result_origin =
                        per_result_origin && !streams_nodes && !$output_config.no_doc;
                    let origins_route = per_result_origin
                        && (m2_file_index.get() > 0
                            || DocumentCursor::document_index(&$cursor).is_some_and(|d| d > 0));
                    let (branch_results, mut result_origins) = if origins_route {
                        results_with_origins(&program.expr, $cursor)
                    } else {
                        (
                            stream_branch_results(&stream_branches, $cursor, streams_nodes),
                            Vec::new().into_iter(),
                        )
                    };
                    for result in branch_results {
                        let origin = result_origins.next();
                        // Separated as yq's printer would (#2427), whatever was printed before.
                        let mut origin_separates =
                            origin.is_some_and(|origin| printed_origins.separates(origin));
                        // A throwaway flag once the document has output: `emit_yaml_doc_separator` sets it.
                        // Not when every result is separated (#2427): each branch writes its own.
                        let mut comma_dummy = false;
                        let doc_streamed_ref: &mut bool = if origin.is_some() {
                            &mut origin_separates
                        } else if doc_has_output && !separate_every_result() {
                            &mut comma_dummy
                        } else {
                            $doc_streamed
                        };
                        // A result that fails prints the diagnostic and nothing else, not even a document
                        // separator ahead of it: a comma's failed branch (#5283), a document whose result
                        // raises eagerly, or a lazy result (`LazySeq`, `LazyObject`, ...) that fails while
                        // draining (#8522), where yq stops the run with no `---` after the last document it
                        // printed.
                        let produces_output = result.produces_output() && !result.is_failure();
                        // `produces_output` is an exhaustive match on
                        // `GenericResult`, not a hand-maintained exclusion
                        // list — a halt/halt_error (#791) with no prior
                        // output (`GenericResult::Halt`) answers `false`
                        // there; an output-bearing halt
                        // (`GenericResult::Partial`) answers `true`.
                        //
                        // #1709, #8522: `result.produces_output()` predicts the
                        // STRUCTURE of the result, not whether a lazy result
                        // (`map(...)`) will succeed without raising or whether
                        // a `-0` result will survive the NUL check, so the
                        // separator is always settled lazily inside
                        // `stream_maybe_colored`'s sink once real output reaches
                        // it. Still gated on `produces_output` (#1709): a
                        // document producing zero results never offers a
                        // separator opportunity at all.
                        let separator = produces_output.then_some(DocSeparatorArgs {
                            doc_streamed: doc_streamed_ref,
                            no_doc: $output_config.no_doc,
                            own_marker: result_opens_with_marker(&result),
                        });
                        // #1708: the per-result terminator write runs *inside*
                        // this render callback, so it goes through the sink's
                        // `write_result_terminator`: when colorizing, that
                        // closes whatever color span is open at the result's
                        // end before writing the real terminator. The
                        // non-colored path writes the real terminator
                        // directly.
                        // #4926: a sort/reverse/unique of the document's own sequence keeps the
                        // comment block above it, which the items' streaming has no node to read.
                        let reordered_head =
                            reorders_root_sequence && matches!(result, GenericResult::LazySeq(_));
                        // #6986: a `map` over a flow-style node is written in flow, as yq writes
                        // it: width 0 is the streamers' flow layout (`IndentSpec::is_compact`).
                        let result_indent = if matches!(result, GenericResult::LazySeq(_))
                            && map_read_nav.as_ref().is_some_and(|nav| {
                                flow_collection_target(nav.as_ref(), $cursor).is_some()
                            }) {
                            IndentSpec {
                                width: 0,
                                unit: yaml_indent.unit,
                            }
                        } else {
                            yaml_indent
                        };
                        let stats = stream_maybe_colored(
                            $writer,
                            $use_color,
                            terminator,
                            separator,
                            ColorSyntax::Yaml,
                            |out| {
                                if reordered_head {
                                    $cursor
                                        .stream_reordered_sequence_head(out)
                                        .map_err(StreamFailure::from)?;
                                }
                                if scalar_document_head {
                                    $cursor
                                        .stream_scalar_document_head(out)
                                        .map_err(StreamFailure::from)?;
                                }
                                result
                                    .stream_yaml_terminating::<_, YqSemantics>(
                                        out,
                                        result_indent,
                                        sort_keys,
                                        // #5721: a header-only document's own line break ends
                                        // it; a NUL replaces that break.
                                        Some(&mut |w: &mut ColorSink<'_, _>| {
                                            w.end_header_only_result(terminator)
                                        }),
                                        |w| w.write_result_terminator(terminator),
                                    )
                                    .map_err(StreamFailure::from)
                            },
                        )?;
                        // `GenericResult::stream_yaml` reports a decode failure
                        // through `stats.error`, not by failing, so the outer
                        // `Result` is only ever `Ok` here. Handled rather than
                        // `unwrap_or_default()`ed anyway (#1615): defaulting would
                        // discard the diagnostic and exit 0, re-creating the exact
                        // silent swallow this change closes, if a future streamer
                        // ever did return `Decode` from this arm.
                        let stats = match stats {
                            Ok(stats) => stats,
                            Err(e) => {
                                report_stream_decode_failure(&mut sink, &e);
                                stream_truncated.set(true);
                                Default::default()
                            }
                        };
                        if stats.count > 0 || stats.truncated {
                            doc_has_output = true;
                        }
                        if per_result_origin && stats.count > 0 {
                            // The first file's first document's results are all of document 0 and
                            // file 0.
                            printed_origins.printed(origin.unwrap_or(jq::ResultOrigin {
                                document: 0,
                                file: 0,
                                detached: false,
                            }));
                            *$doc_streamed = true;
                        }
                        if check_inplace_yaml_readback
                            && !stream_emitted_string.get()
                            && stats.count > 0
                            && generic_result_has_top_level_string(&result)
                        {
                            stream_emitted_string.set(true);
                        }
                        any_truthy |= stats.any_truthy;
                        absorb_stream_stats(&mut sink, &stats);
                        // #1615: an evaluated result can be a *container* holding
                        // an undecodable scalar, in which case the cursor stream
                        // is already part-written when it fails -- same truncation
                        // the identity branches produce, so it needs the same
                        // stop. Gated on `truncated`, never on `stats.error`: an
                        // ordinary uncaught error writes nothing to `out`, so it
                        // leaves nothing unterminated; the caller ends the run on
                        // one the program raised (`eval_error_ends_run!`, #2810).
                        if stats.truncated {
                            stream_truncated.set(true);
                        }
                        if stream_truncated.get()
                            || sink.halted().is_some()
                            || sink.ends_run_since(errors_before)
                        {
                            break;
                        }
                    }
                }
            } else {
                // M2 path: JSON output streaming
                if is_identity {
                    // P9 path: stream directly without evaluation
                    // See the YAML identity branch above (#1615).
                    let rendered = stream_maybe_colored(
                        $writer,
                        $use_color,
                        terminator,
                        None,
                        ColorSyntax::Json,
                        |sink| {
                            json_ascii!($output_config.ascii_output, sink, |out| {
                                // Explicit `DocumentCursor::stream_json(...)`
                                // (not `$cursor.stream_json::<_, YqSemantics>(...)`): this
                                // macro body is shared by both `YamlCursor`
                                // and `JsonCursor` call sites, and only
                                // `YamlCursor` has an *inherent* method of
                                // this name (its own public
                                // `YamlCursor::stream_json`, unrelated to
                                // #1576's `JsonConvention` parameter) --
                                // inherent methods win method-call-syntax
                                // resolution over the trait unconditionally,
                                // so `$cursor.stream_json::<_, YqSemantics>(...)` would silently
                                // pick a different, 3-argument method there.
                                // The explicit trait call always reaches
                                // `DocumentCursor::stream_json` for both
                                // cursor types.
                                DocumentCursor::stream_json(
                                    &$cursor,
                                    out,
                                    json_indent,
                                    sort_keys,
                                    JsonConvention::Preserve,
                                )
                            })
                        },
                    )?;
                    if let Err(e) = rendered {
                        report_stream_decode_failure(&mut sink, &e);
                        stream_truncated.set(true);
                    } else {
                        terminator.write_io($writer)?;
                        // Streaming skips evaluation, so inspect the document
                        // value directly to keep `-e` falsy tracking (#178).
                        if args.exit_status {
                            // yq's `-e` rule (#8181); a document is never an alias.
                            any_truthy |= !$cursor.is_yq_no_match(true);
                        }
                    }
                } else {
                    // M2 path: evaluate and stream results
                    //
                    // Collapsed via `discard_yq_partial_prefix` (#2392); this
                    // branch never calls `produces_output()` (the 4th
                    // `stream_maybe_colored` arg below is a hardcoded
                    // `None`), so there's no ordering constraint here beyond
                    // preceding `stream_json` itself.
                    // #5283: see the YAML arm above.
                    let errors_before = sink.program_error_count();
                    let branch_results =
                        stream_branch_results(&stream_branches, $cursor, streams_nodes);
                    // #8669: a result sees the nodes an earlier one of this document wrote.
                    let _run = succinctly::yaml::JsonResultRun::enter();
                    for result in branch_results {
                        let stats = stream_maybe_colored(
                            $writer,
                            $use_color,
                            terminator,
                            None,
                            ColorSyntax::Json,
                            |sink| {
                                json_ascii!($output_config.ascii_output, sink, |out| {
                                    result
                                        .stream_json::<_, YqSemantics>(
                                            out,
                                            json_indent,
                                            sort_keys,
                                            JsonConvention::Preserve,
                                            |w| {
                                                // `Colored` feeds the raw
                                                // terminator byte to JSON's
                                                // colorizer (#1709, #808),
                                                // `Direct` writes it, and
                                                // `NulChecked` needs the dispatch
                                                // to trigger its per-result flush.
                                                // `dispatch_result_terminator`
                                                // (not `write_result_terminator`
                                                // directly) since `--ascii-output`
                                                // wraps `w` in `AsciiEscapeWriter`
                                                // here, which has no
                                                // `ColorSink`-specific methods of
                                                // its own.
                                                w.dispatch_result_terminator(terminator)
                                            },
                                        )
                                        .map_err(StreamFailure::from)
                                })
                            },
                        )?;
                        // See the YAML branch above (#1615).
                        let stats = match stats {
                            Ok(stats) => stats,
                            Err(e) => {
                                report_stream_decode_failure(&mut sink, &e);
                                stream_truncated.set(true);
                                Default::default()
                            }
                        };
                        any_truthy |= stats.any_truthy;
                        absorb_stream_stats(&mut sink, &stats);
                        // #1615: an evaluated result can be a *container* holding
                        // an undecodable scalar, in which case the cursor stream
                        // is already part-written when it fails -- same truncation
                        // the identity branches produce, so it needs the same
                        // stop. Gated on `truncated`, never on `stats.error`: an
                        // ordinary uncaught error writes nothing to `out`, so it
                        // leaves nothing unterminated; the caller ends the run on
                        // one the program raised (`eval_error_ends_run!`, #2810).
                        if stats.truncated {
                            stream_truncated.set(true);
                        }
                        if stream_truncated.get()
                            || sink.halted().is_some()
                            || sink.ends_run_since(errors_before)
                        {
                            break;
                        }
                    }
                }
            }
        }};
    }

    // #2810: real yq stops at the first error the program raises and reads no further document or
    // file, keeping what the earlier ones already printed. A decode failure (`stream_truncated`),
    // a resource cap and a `halt` are not that kind of error and have their own handling.
    macro_rules! eval_error_ends_run {
        () => {
            sink.halted().is_none() && !stream_truncated.get() && sink.ends_run_since(0)
        };
    }

    if can_fast_path {
        // M2 streaming fast path: evaluate expression and stream results directly
        // Track global document index across all files for --doc filtering
        let mut global_doc_index: usize = 0;
        // Whether any document has produced YAML output yet — drives `---`
        // separator placement between documents (#175).
        let mut yaml_doc_streamed = false;

        if input_files.is_empty() {
            let fmt = resolve_input_format(args.input_format, None);
            let (yaml_bytes, fmt, had_bom) = read_input_noting_empty_document(
                read_stdin()?,
                fmt,
                &input_files,
                0,
                args.front_matter.is_some(),
                true,
            )
            .unwrap_or_else(|| (Vec::new(), fmt, false));
            // #1616: a `-p json` document's invalid UTF-8, for JSON output.
            let yaml_bytes = substitute_json_utf8(yaml_bytes, fmt, args.output_format);
            if let Some(code) = yaml_validate_guard(&yaml_bytes, fmt, args.validate, None) {
                return Ok(code);
            }
            let (mut yaml_bytes, had_bom) = settle_bom_source(yaml_bytes, had_bom);
            let mut index = if fmt == InputFormat::Json {
                // #2279: see `evaluate_yaml_direct_filtered`'s own call.
                // #2839: several top-level values are several documents.
                let (index, stream) = build_json_sourced_streaming(&yaml_bytes)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                if let Some(stream) = stream {
                    yaml_bytes = stream;
                }
                index
            } else {
                let (index, len) = build_yq_documents(&yaml_bytes, had_bom, false, None)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                yaml_bytes.truncate(len);
                index
            };
            // #4987: yq's rendering of a mapping expands only an alias `<<` source.
            index.render_merges_through_aliases_only();
            note_synthesized_empty(&mut index); // #5008

            // #1350/#2486: `--sort-keys` has no soundness pass on the M2
            // fast path below -- fall back to the DOM evaluator (via
            // `program.expr`, so any M2-streamable filter gets its own
            // correct evaluation here, not just identity) for this whole
            // input, which already gets it right. `index` is already built
            // (this check costs nothing extra); the fallback itself is a
            // second parse of `yaml_bytes`, paid only where it is taken.
            if needs_dom_fallback(
                sort_keys,
                output_config.output_format,
                &index,
                &program.expr,
                &yaml_bytes,
            ) {
                // The fallback parses `yaml_bytes` again, so the first index is not kept beside it.
                drop(index);
                let doc_filter = args.document.map(|target| (target, global_doc_index));
                // Single stdin input, no further reads to filter -- unlike
                // the per-file loop's identical call below, `global_doc_index`
                // is never consulted again after this `return`.
                let _num_docs = stream_yaml_sort_keys_alias_fallback(
                    &mut writer,
                    &yaml_bytes,
                    &program.expr,
                    doc_filter,
                    &mut sink,
                    &output_config,
                    FallbackStreamState {
                        strip_style: args.pretty_print,
                        sort_keys,
                        doc_streamed: &mut yaml_doc_streamed,
                        any_truthy: &mut any_truthy,
                        after_bom: had_bom,
                    },
                )?;
                writer.flush()?;
                if let Some(code) = sink.halted() {
                    return Ok(code);
                }
                // No `write_terminator` here (unlike the P9 fast path's own
                // identity branch below): `output_value`, which
                // `stream_yaml_sort_keys_alias_fallback` calls per result,
                // already writes its own terminator after each one -- an
                // extra call here double-terminated every result (caught by
                // this fix's own tests). A sort of a mapping reports its refusal (a repeated
                // key) through the sink, which the exit code has to see (#4386).
                return Ok(run_exit_code(&sink, args.exit_status, any_truthy));
            }

            let root = index.root(&yaml_bytes);

            // Output each document using M2 streaming
            match root.value() {
                YamlValue::Sequence(mut docs) => {
                    while let Some((cursor, rest)) = docs.uncons_cursor() {
                        // Apply --doc filter if specified
                        let should_process = args
                            .document
                            .is_none_or(|target| global_doc_index == target);
                        if should_process {
                            stream_cursor!(
                                cursor,
                                &mut writer,
                                can_yaml_fast_path,
                                &mut yaml_doc_streamed,
                                output_config.use_color,
                                output_config
                            );
                            // #1615: a truncated identity render has no
                            // newline closing it, so continuing would weld the
                            // next document's `---` onto the cut-off line --
                            // producing output that reads back as valid YAML
                            // with a fabricated value (`b: ---`), which is
                            // worse than the silent `null` this change
                            // replaces. Real yq aborts the whole run on this
                            // input anyway.
                            if sink.halted().is_some() || stream_truncated.get() {
                                break;
                            }
                            if eval_error_ends_run!() {
                                break;
                            }
                        }
                        global_doc_index += 1;
                        docs = rest;
                    }
                }
                _ => {
                    // Single document case. Defensive fallback only: the root
                    // cursor (bp_pos 0) always reports the virtual document
                    // sequence, so documents — including #175 `---` separator
                    // handling — go through the Sequence arm above.
                    if args.document.is_none() || args.document == Some(0) {
                        if is_identity {
                            // P9 path for identity on single doc
                            let streamed_ok = if can_yaml_fast_path {
                                // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code, see the tolerated lines below"
                                // No result ended here -- `write_terminator`
                                // below writes directly, after the colored text (#1708).
                                stream_or_report(
                                    &mut writer,
                                    output_config.use_color,
                                    terminator_from_config(&output_config),
                                    &mut sink,
                                    ColorSyntax::Yaml, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                    |out| root.stream_yaml_document(out, yaml_indent, sort_keys),
                                )?
                            } else {
                                stream_or_report(
                                    &mut writer,
                                    output_config.use_color,
                                    terminator_from_config(&output_config),
                                    &mut sink,
                                    ColorSyntax::Json, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                    |sink| {
                                        json_ascii!(output_config.ascii_output, sink, |out| {
                                            root.stream_json_document(out, json_indent, sort_keys)
                                        })
                                    },
                                )?
                            };
                            if streamed_ok {
                                write_terminator(&mut writer, &output_config)?;
                                // `root` is the virtual document sequence; falsiness
                                // lives on the actual document value (#178).
                                if args.exit_status {
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    any_truthy |= root.first_child().is_some_and(|c| !c.is_falsy());
                                    // patchcov: coverage end
                                }
                            }
                        } else {
                            // M2 path: need to get the actual document cursor
                            if let Some(doc_cursor) = root.first_child() {
                                stream_cursor!(
                                    doc_cursor,
                                    &mut writer,
                                    can_yaml_fast_path,
                                    &mut yaml_doc_streamed,
                                    output_config.use_color,
                                    output_config
                                );
                            }
                        }
                    }
                }
            }
        } else {
            let run_input_format = resolve_run_input_format(args.input_format, &input_files);
            'm2_files: for (file_index, file_path) in input_files.iter().enumerate() {
                // #2839: yq stops reading at a stream's bad value, so later files are never read.
                if stream_tail_error_pending() {
                    break;
                }
                // #2427: `file_index` is a per-file constant on this path -- each
                // file is evaluated independently, so there is no combined
                // array whose top-level index could stand in for it. Real yq
                // stamps the number on every node as it decodes the file
                // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
                // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
                // on both binaries because of it.
                let path = Path::new(file_path);
                if is_drained_stdin_file_argument(path) {
                    continue;
                }
                // A later file's read failure can fire after `writer`
                // already buffered real output from earlier files in this
                // same loop (review of #1673, same class as the
                // `yaml_validate_guard`/`YamlIndex::build` returns just
                // below) -- `flush_then_err` keeps this error as the
                // reported one even if the flush also fails.
                let (yaml_bytes, fmt, had_bom) = match read_file(path, file_index) {
                    Ok(bytes) => match read_input_noting_empty_document(
                        bytes,
                        // #4394: the first file's extension decides for all of them.
                        run_input_format,
                        &input_files,
                        file_index,
                        args.front_matter.is_some(),
                        glue_leading_marker_for(args.eval_all, file_index),
                    ) {
                        Some(read) => read,
                        None => continue,
                    },
                    Err(e) => return flush_then_err(&mut writer, e),
                };
                // #5721: entered once the file is read, which is when the run learns whether
                // its document is the synthesized empty one (that has no file to name).
                let _file_index_scope = file_index_scope_for(file_index);
                m2_file_index.set(file_index);
                // #2427: a file after the first printed result's separates every result.
                let _every_result =
                    SeparateEveryResult::enter(results_are_input_documents && yaml_doc_streamed);
                // #1616: see the stdin block above.
                let yaml_bytes = substitute_json_utf8(yaml_bytes, fmt, args.output_format);
                if let Some(code) =
                    yaml_validate_guard(&yaml_bytes, fmt, args.validate, Some(file_path))
                {
                    // Sibling of jq_runner.rs's identical fix (#1563): a
                    // later file's validation failure can fire after
                    // `writer` already buffered real output from earlier
                    // files in this same `'m2_files` loop. The halt case
                    // just above (`break 'm2_files`) reaches this
                    // function's own tail `writer.flush()?` by falling
                    // through; this early `return` doesn't, and used to
                    // rely on `writer`'s `Drop` impl instead -- which
                    // silently swallows a flush error rather than
                    // propagating it.
                    writer.flush()?;
                    return Ok(code);
                }
                // #2279: see `evaluate_yaml_direct_filtered`'s own call.
                let (mut yaml_bytes, had_bom) = settle_bom_source(yaml_bytes, had_bom);
                let built = if fmt == InputFormat::Json {
                    build_json_sourced_streaming(&yaml_bytes).map(|(index, stream)| {
                        if let Some(stream) = stream {
                            yaml_bytes = stream;
                        }
                        index
                    })
                } else {
                    let controls_no_head = !glue_leading_marker_for(args.eval_all, file_index);
                    build_yq_documents(&yaml_bytes, had_bom, controls_no_head, Some(file_path)).map(
                        |(index, len)| {
                            yaml_bytes.truncate(len);
                            index
                        },
                    )
                };
                let mut index = match built {
                    Ok(index) => index,
                    Err(e) => {
                        let e = anyhow::anyhow!("YAML parse error in {file_path}: {e}");
                        return flush_then_err(&mut writer, e);
                    }
                };
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008

                // #1350/#2486: see the stdin branch's identical check above
                // for the full rationale.
                if needs_dom_fallback(
                    sort_keys,
                    output_config.output_format,
                    &index,
                    &program.expr,
                    &yaml_bytes,
                ) {
                    // The fallback parses `yaml_bytes` again, so the first index is not kept beside it.
                    drop(index);
                    let doc_filter = args.document.map(|target| (target, global_doc_index));
                    let num_docs = stream_yaml_sort_keys_alias_fallback(
                        &mut writer,
                        &yaml_bytes,
                        &program.expr,
                        doc_filter,
                        &mut sink,
                        &output_config,
                        FallbackStreamState {
                            strip_style: args.pretty_print,
                            sort_keys,
                            doc_streamed: &mut yaml_doc_streamed,
                            any_truthy: &mut any_truthy,
                            after_bom: had_bom,
                        },
                    )?;
                    global_doc_index += num_docs;
                    if sink.halted().is_some() || stream_truncated.get() || eval_error_ends_run!() {
                        break 'm2_files;
                    }
                    continue 'm2_files;
                }

                let root = index.root(&yaml_bytes);

                match root.value() {
                    YamlValue::Sequence(mut docs) => {
                        while let Some((cursor, rest)) = docs.uncons_cursor() {
                            // Apply --doc filter if specified
                            let should_process = args
                                .document
                                .is_none_or(|target| global_doc_index == target);
                            if should_process {
                                stream_cursor!(
                                    cursor,
                                    &mut writer,
                                    can_yaml_fast_path,
                                    &mut yaml_doc_streamed,
                                    output_config.use_color,
                                    output_config
                                );
                                // Halt outranks every remaining document and
                                // file (#791): without this, a `halt` nested
                                // inside `first(...)`/`last(...)`/a computed
                                // index — the only shapes that reach the M2
                                // path with a halt at all, see
                                // `can_use_m2_streaming` — would keep
                                // streaming further documents and files
                                // instead of stopping immediately.
                                // #1615: see the `Sequence` arm's note above.
                                if sink.halted().is_some()
                                    || stream_truncated.get()
                                    || eval_error_ends_run!()
                                {
                                    break 'm2_files;
                                }
                            }
                            global_doc_index += 1;
                            docs = rest;
                        }
                    }
                    _ => {
                        // Single document case. Defensive fallback only: the
                        // root cursor (bp_pos 0) always reports the virtual
                        // document sequence, so documents — including #175
                        // `---` separator handling — go through the Sequence
                        // arm above.
                        let should_process = args
                            .document
                            .is_none_or(|target| global_doc_index == target);
                        if should_process {
                            if is_identity {
                                // P9 path for identity on single doc
                                let streamed_ok = if can_yaml_fast_path {
                                    // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code, see the tolerated lines below"
                                    // No result ended here -- `write_terminator`
                                    // below writes directly, after the colored text (#1708).
                                    stream_or_report(
                                        &mut writer,
                                        output_config.use_color,
                                        terminator_from_config(&output_config),
                                        &mut sink,
                                        ColorSyntax::Yaml, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                        |out| {
                                            root.stream_yaml_document(out, yaml_indent, sort_keys)
                                        },
                                    )?
                                } else {
                                    stream_or_report(
                                        &mut writer,
                                        output_config.use_color,
                                        terminator_from_config(&output_config),
                                        &mut sink,
                                        ColorSyntax::Json, // patchcov: coverage tolerate-line reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (see the tolerated arm below)"
                                        |sink| {
                                            json_ascii!(output_config.ascii_output, sink, |out| {
                                                root.stream_json_document(
                                                    out,
                                                    json_indent,
                                                    sort_keys,
                                                )
                                            })
                                        },
                                    )?
                                };
                                if streamed_ok {
                                    write_terminator(&mut writer, &output_config)?;
                                    // `root` is the virtual document sequence;
                                    // falsiness lives on the actual document
                                    // value (#178).
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    if args.exit_status {
                                        any_truthy |=
                                            root.first_child().is_some_and(|c| !c.is_falsy());
                                    }
                                    // patchcov: coverage end
                                }
                            } else {
                                // M2 path: need to get the actual document cursor
                                if let Some(doc_cursor) = root.first_child() {
                                    stream_cursor!(
                                        doc_cursor,
                                        &mut writer,
                                        can_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        output_config.use_color,
                                        output_config
                                    );
                                    // See the matching check in the `Sequence` arm above.
                                    // #1615 adds the truncation term.
                                    if sink.halted().is_some()
                                        || stream_truncated.get()
                                        || eval_error_ends_run!()
                                    {
                                        break 'm2_files;
                                    }
                                }
                            }
                        }
                        global_doc_index += 1;
                    }
                }
            }
        }
    } else if args.eval_all && !eval_all_per_document {
        // Handle --eval-all: evaluate the filter once over the list of every
        // document of every file, exposing `file_index`/`fileIndex`/`fi`
        // (#715). Input-gathering mirrors --slurp's DOM path (all_docs
        // collection), but tracks each document's origin file and
        // within-file document index alongside it, and evaluates via
        // `eval_documents_together` -- which builds one context-list entry
        // per document rather than handing the expression an array of them
        // (#2427). `--front-matter` is rejected in combination above, so
        // every gathered body is `None` here.
        let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
            Some(gathered) => gathered,
            None => gather_input_sources(
                &input_files,
                args.input_format,
                args.front_matter,
                args.validate,
                args.output_format,
                args.eval_all,
                false,
            )?,
        };
        if let Some(code) = validate_exit_code {
            // #1564: --eval-all combines every source into one evaluation
            // (see below), so a partial set missing the file that failed
            // (and everything after it) can't stand in for "every file
            // combined" -- bail before evaluating anything, unlike the
            // per-file-independent paths this issue actually fixes.
            return Ok(code);
        }

        // #1493 review: this branch was missed by the original fix --
        // every other output-producing branch resolves `Auto` per-source,
        // but `--eval-all` combines every source into one evaluation the
        // same way `--slurp` does, so it gets the identical "uniform
        // format across every source, falling back to Yaml if they
        // disagree" treatment `--slurp`'s own fix already established
        // (see that branch's own comment for the real-yq-mismatch
        // rationale on the mixed-format case).
        let mut source_formats = input_sources
            .iter()
            .map(|(_, format, ..)| output_basis_format(&args, &input_files, *format));
        let uniform_format = match source_formats.next() {
            Some(first) if source_formats.all(|f| f == first) => first,
            _ => InputFormat::Yaml,
        };
        let output_config = output_config.for_source(&args, uniform_format);

        // #2427: the document *list*, not a slurped array. Real `ea` is the
        // ordinary evaluator with the initial context set to every document
        // of every file, each one flagged `EvaluateTogether`
        // (`pkg/yqlib/utils.go:85`) -- so `.name`, `keys`, `length` and
        // `del(.name)` all apply per document, while `[.]` collects across
        // the whole list. Each entry carries its own `(file, document)`
        // origin, which is what `file_index`/`document_index` read back.
        // A run that reached here from the per-document gate (#4380) has already
        // evaluated the list and failed; it hands the results over rather than
        // evaluating, and reporting, a second time.
        // #8212: the documents a lone key rename was evaluated over, kept to find the keys it renamed.
        let is_key_rename = matches!(
            strip_parens(&program.expr),
            Expr::MetaAssign {
                slot: MetaSlot::KeyName,
                ..
            }
        );
        let mut renamed_docs = None;
        let results = match eval_all_results.take() {
            Some(results) => results,
            None => {
                let presented_sources = ea_presentation::presented_sources(
                    eval_all_presents(&args, &input_files),
                    false,
                    &input_sources,
                );
                let (all_docs, presented_indexes, alias_tables) = eval_all_documents_keeping(
                    &input_sources,
                    args.document,
                    &presented_sources,
                    true,
                )?;
                eval_all_document_count = Some(all_docs.len());
                let _positions = source_positions::enter(&program.expr, &input_sources);
                let _names = eval_all_names_scope();
                let _shared_nodes = eval_all_shared_nodes_scope(&program.expr, &input_sources);
                let _unshared = unshared_document_scope(&program.expr, || {
                    sources_share_no_node(&input_sources)
                });
                ea_presented =
                    ea_presentation::enter(&input_sources, presented_indexes, &all_docs, false);
                let (query_result, origins) = eval_documents_together_noting_origins(
                    &program.expr,
                    &all_docs,
                    eval_all_origins,
                    ea_presented.as_mut(),
                    alias_tables,
                );
                let results = query_result_to_owned_values(query_result, &mut sink);
                eval_all_result_origins = origins;
                if is_key_rename {
                    renamed_docs = Some(all_docs);
                }
                results
            }
        };

        // #4380: a merge of the documents (`. as $x ireduce ({}; . * $x)`) keeps what each document
        // says about its nodes; the replay is used when it gives the value the evaluator gave.
        let merged_tree = (results.len() == 1 && args.document.is_none() && !args.null_input)
            .then_some(())
            .filter(|()| reshape_presentation::merge_idiom(&program.expr))
            .and_then(|()| eval_all_documents_with_trees(&input_sources))
            .and_then(|docs| reshape_presentation::trace_eval_all_merge(&program.expr, &docs))
            .filter(|(value, _)| *value == results[0])
            // The comments only: a merge keeps the left node's style and takes the right's in places that
            // are not modelled here, and the printer without a tree was block style throughout.
            .map(|(value, tree)| {
                strip_presentation_style(
                    &value,
                    &reshape_presentation::without_flow_collection_comments(tree),
                )
            });
        // #8212: a lone key rename marks the new string keys of each document's result, so a key
        // that reads as another type is quoted as yq quotes it (`"123": 2`).
        // The documents carry no tags, so a source that may tag a key (`!foo 7: 3`, which yq keeps
        // bare) marks nothing.
        let rename_trees = (is_key_rename
            && merged_tree.is_none()
            && !input_sources.iter().any(|source| source.0.contains(&b'!')))
        .then(|| {
            reshape_presentation::eval_all_rename_trees(
                &program.expr,
                || {
                    let docs = match renamed_docs.take() {
                        Some(docs) => docs,
                        None => eval_all_documents(&input_sources, args.document).ok()?,
                    };
                    Some(docs.into_iter().map(|(doc, ..)| doc).collect())
                },
                &results,
            )
        })
        .flatten();
        // #8506: yq prints `---` between two results when the document they come from changes, not
        // between any two results. An owned result does not say which document it came from, so a
        // run over at most one document, where no result can change it, prints none (`.a | .[] | . + 1`
        // over `a: [1, 2]` is `2` / `3`). Over several documents the separator stays between every pair
        // of results.
        let several_documents = results.len() > 1
            && !has_split_doc
            // Both routes to here count the documents they read; none counted keeps the separator.
            && eval_all_document_count.is_none_or(|count| count > 1);
        let eval_all_render = EvalAllRender {
            origins: eval_all_result_origins
                .as_deref()
                .filter(|origins| origins.len() == results.len()),
            merged_tree: merged_tree.as_ref(),
            rename_trees: rename_trees.as_deref(),
            presented: ea_presented
                .as_ref()
                .map(|presented| (presented, &input_sources[..])),
            output_config: &output_config,
            has_split_doc,
            several_documents,
            strip_style: args.pretty_print,
        };
        let eval_all_outcome = match split_expr.as_ref() {
            Some(split_expr) => EvalAllRenderOutcome {
                any_truthy: split_eval_all_results(
                    &results,
                    &eval_all_render,
                    split_expr,
                    SplitFiles::new(split_exp_format, split_encoder.clone()),
                    results_have_no_document,
                    &mut sink,
                )?,
                emitted_string: false,
            },
            None => render_eval_all_results(&mut writer, &results, &eval_all_render)?,
        };
        any_truthy |= eval_all_outcome.any_truthy;
        // #7042: `-i` with `--eval-all` writes the results of the one evaluation to the first file and
        // leaves the others as they are, as yq does. A halt or a reported error keeps the file as it
        // was (#1615), as does an `-e` run that found no match (#8171), and so does a YAML file with a
        // complex mapping key (#3463) that would be written back without it.
        if args.inplace && !args.null_input {
            let Some(first) = input_files.first() else {
                anyhow::bail!("--inplace requires at least one file argument");
            };
            let mut output = writer.take_buffered()?;
            if sink.halted().is_none()
                && sink.report_count() == reports_before_eval_all
                && !found_no_match(args.exit_status, any_truthy)
            {
                let format = resolve_run_input_format(args.input_format, &input_files);
                if format != InputFormat::Json {
                    let mut original = std::fs::read(first)
                        .with_context(|| format!("failed to read file: {first}"))?;
                    let bom_len = front_matter::leading_bom_len(&original);
                    original.drain(..bom_len);
                    let after_bom = bom_len > 0;
                    if !after_bom && HEADER_PREPROCESS.load(std::sync::atomic::Ordering::Relaxed) {
                        if let Some(glued) =
                            succinctly::yaml::glue_after_leading_marker_text(&original)
                        {
                            original = glued;
                        }
                    }
                    // #8177: two first files the walk would refuse, where yq writes the run's
                    // results into them: an empty YAML one, and a transcoded one (TOML, XML, ...,
                    // which reads as `Yaml` here too), whose text is not YAML and holds no complex
                    // key. A transcoded file that is empty or has no document, or that may hold a
                    // comment `--eval-all` would drop (#4380), keeps the walk.
                    let skip_walk = match transcoded_input() {
                        Some(input) => {
                            !original.is_empty()
                                && !may_hold_comment(input, &original)
                                && input_sources
                                    .first()
                                    .is_some_and(|source| source.4 == 0 && !source.0.is_empty())
                        }
                        None => original.is_empty() && format == InputFormat::Yaml,
                    };
                    if !skip_walk {
                        refuse_yaml_complex_keys_for_inplace(&original, first, after_bom)?;
                    }
                }
                // #8172: a first file holding no document `--doc` selects keeps its bytes.
                let first_holds_selected_doc = args.document.is_none()
                    || match input_sources.first() {
                        Some(source) if source.4 == 0 => {
                            !eval_all_documents(std::slice::from_ref(source), args.document)?
                                .is_empty()
                        }
                        _ => false,
                    };
                if first_holds_selected_doc {
                    if check_inplace_yaml_readback
                        && eval_all_outcome.emitted_string
                        && !output.is_empty()
                        && YamlIndex::build_yq(&output).is_err()
                    {
                        let _wrap_guard = WrapScalarsGuard::enable();
                        let mut rewritten = Vec::new();
                        render_eval_all_results(&mut rewritten, &results, &eval_all_render)?;
                        if let Err(err) = YamlIndex::build_yq(&rewritten) {
                            anyhow::bail!(
                                "cannot write in-place output to {first}: rendered YAML does not read back even with --unwrapScalar=false ({err})"
                            );
                        }
                        output = rewritten;
                    }
                    std::fs::write(first, &output)
                        .with_context(|| format!("failed to write to file: {first}"))?;
                }
            }
        }
    } else if let Some(split_expr) = split_expr.as_ref() {
        // Handle --split-exp: write each result to its own file (named by
        // evaluating `split_expr` against it, with `$index` bound to its
        // zero-based output index) instead of stdout. `--front-matter` is
        // rejected in combination above, so no extraction step is needed
        // here; the input-gathering below otherwise mirrors the standard
        // path at the bottom of this function.
        let mut output_index: i64 = 0;
        let mut written_split_files = SplitFiles::new(split_exp_format, split_encoder.clone());

        if args.null_input {
            let unshared = unshared_document_scope(&program.expr, || true);
            let results = evaluate_input(&OwnedValue::Null, &program.expr, &mut sink)?;
            drop(unshared);
            // Snapshotted before the loop: if the *main* filter already
            // halted after producing several values (e.g. `1,2,3,halt`),
            // `results` is the full legitimate pre-halt prefix and every
            // element still owes its file — `sink.halted()` must not be
            // misread as "this iteration halted" until a *new* halt (from
            // this batch's own split-filename evaluation) actually occurs
            // (#791, mirrors `write_split_result`'s own `halted_before`).
            let halted_before_batch = sink.halted().is_some();
            // No source to match against `--null-input` (#1493): real yq's
            // own `-o=auto` here still defaults to Yaml (confirmed live),
            // matching `Self::for_source`'s own "nothing to match" arm.
            let null_input_output_config = output_config.for_source(&args, InputFormat::Yaml);
            for (at, result) in results.iter().enumerate() {
                any_truthy |= !jq::yq_owned_no_match(result); // patchcov: coverage tolerate-line reason="unreachable: run_yq_inner clears args.null_input before this branch (#7052: -n runs as an empty stdin), so this --null-input route has no caller"

                // #7053: the results of a null input are one document's.
                write_split_result(
                    result,
                    &CommentTree::empty(),
                    split_expr,
                    SplitPosition {
                        output_index,
                        origin: None,
                        first_in_doc: at == 0,
                        node: SplitNode::default(), // patchcov: coverage tolerate-line reason="unreachable: null_input handled above"
                    },
                    &null_input_output_config,
                    &mut written_split_files,
                    &mut sink,
                )?;
                output_index += 1;
                // #7036: see the `'files` loop below.
                if written_split_files.run_ended {
                    break;
                }
                // halt/halt_error (#791) outranks writing any further split
                // files, but only once introduced during this batch.
                if !halted_before_batch && sink.halted().is_some() {
                    break;
                }
            }
        } else {
            // `--front-matter` is rejected in combination above, so every
            // gathered body is `None` here.
            let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
                Some(gathered) => gathered,
                None => gather_input_sources(
                    &input_files,
                    args.input_format,
                    args.front_matter,
                    args.validate,
                    args.output_format,
                    args.eval_all,
                    !args.eval_all,
                )?,
            };
            // #1564: unlike --eval-all/--slurp, each file's split output is
            // already written independently of the others (the loop below)
            // -- process whatever passed and report the failure once done,
            // instead of losing every earlier file's already-valid output.
            deferred_validate_exit_code = validate_exit_code;

            let mut global_doc_index: usize = 0;
            'files: for (bytes, format, _, after_bom, file_index) in &input_sources {
                enter_gathered_front_matter(*file_index);
                // #2839: see the `'m2_files` loop.
                if stream_tail_error_pending() {
                    break;
                }
                // #2427: `file_index` is a per-file constant on this path -- each
                // file is evaluated independently, so there is no combined
                // array whose top-level index could stand in for it. Real yq
                // stamps the number on every node as it decodes the file
                // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
                // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
                // on both binaries because of it.
                let _file_index_scope = file_index_scope_for(*file_index);
                // Record every result's `(document, file, detached)` origin on the per-file
                // `--split-exp` route (#9399, #9474), preserving real document indices even when
                // earlier documents yield no results. Not under `--doc`, whose document prints as
                // if it were the only one.
                let dom_origins =
                    if args.document.is_none() && !has_split_doc && !results_have_no_document {
                        Some(if input_document_results {
                            DomOriginsScope::enter_local(*file_index)
                        } else {
                            DomOriginsScope::enter_all(*file_index)
                        })
                    } else {
                        None
                    };

                // Yaml/Auto and Json both go through the same cursor-native
                // evaluator now (#1398) -- JSON is a YAML subset, and
                // routing it through `YamlIndex`/`mark_json_sourced` here
                // (rather than `parse_input`'s eager `OwnedValue`
                // materialization) is what keeps duplicate-key handling
                // consistent regardless of which format the same logical
                // document arrived as. `--slurp`/`--eval-all`/`--inplace`'s
                // DOM fallback still use the old `parse_input`/
                // `evaluate_input` pair for both formats -- a separate,
                // already-tracked issue (#1343), not touched here.
                let doc_filter = args.document.map(|target| (target, global_doc_index));
                // Per-file `OutputConfig` (#978/#1398's `json_sourced_floats`,
                // #1493's `Auto` resolution) -- both need this specific
                // source's own `InputFormat`, not the invocation-wide
                // default, since `--input-format auto` can mix JSON and
                // YAML sources in one run.
                let file_output_config = output_config
                    .for_source(&args, output_basis_format(&args, &input_files, *format));
                // Split-exp output files carry real comments when written
                // as YAML, same as the main output path (#710) -- resolved
                // per-file now, not the invocation-wide default (#1493).
                let need_comments = file_output_config.output_format == OutputFormat::Yaml
                    || split_for_enc
                    || split_reads_context(split_expr);
                let _json_out = JsonOutputModeGuard::enter(
                    file_output_config.output_format == OutputFormat::Json,
                );
                let evaluated = evaluate_yaml_direct_keeping(
                    bytes,
                    &program.expr,
                    doc_filter,
                    &mut sink,
                    DirectEvalOptions {
                        need_comments,
                        strip_style: args.pretty_print,
                        sort_keys: output_config.sort_keys,
                        mark_json_sourced: *format == InputFormat::Json,
                        stop_at_error: true,
                        after_bom: *after_bom,
                        controls_no_head: !glue_leading_marker_for(args.eval_all, *file_index),
                        print_to_bad_document: !args.eval_all,
                    },
                    Some(split_for_enc),
                );
                drop(_json_out);
                let (doc_results, num_docs, index, streamed, len) = match evaluated {
                    Ok(done) => done,
                    Err(error) => {
                        // #9173: the files before this one are written.
                        let file = input_files.get(*file_index).map(String::as_str);
                        defer_later_file_error(error, file, output_index > 0)?;
                        break 'files;
                    }
                };
                global_doc_index += num_docs;
                let doc_root = index.root(streamed.as_deref().unwrap_or(&bytes[..len]));
                let file_origins = dom_origins
                    .as_ref()
                    .map(|_| DomOriginsScope::take_documents())
                    .unwrap_or_default();
                let mut file_origins = file_origins.iter();
                // A filter whose every result is freshly built has no document or file (#9399).
                // Not under `--doc`, whose document prints as if it were the only one.
                let known_origin =
                    (args.document.is_none() && results_have_no_document).then_some(FRESH_RESULT);
                for (doc_node_id, results, node_ids) in doc_results {
                    let pristine = doc_root.at_node_id(doc_node_id);
                    let mut origins = file_origins
                        .next()
                        .flatten()
                        .filter(|origins| origins.len() == results.len());
                    // See the --null-input arm above: a halt already
                    // present when this document's batch starts
                    // means every element of `results` is a
                    // legitimate pre-halt prefix that still owes its
                    // file, so only a *new* halt (from this batch's
                    // own split-filename evaluation) should stop the
                    // loop early (#791).
                    let halted_before_batch = sink.halted().is_some();
                    for (at, (result, comments)) in results.iter().enumerate() {
                        any_truthy |= !jq::yq_owned_no_match(result);
                        let origin =
                            known_origin.or_else(|| origins.as_mut().and_then(Iterator::next));
                        let cursor = (node_ids.len() == results.len()
                            && !origin.is_some_and(|o| o.detached))
                        .then(|| node_ids[at])
                        .flatten()
                        .and_then(|id| doc_root.at_node_id(id))
                        .map(SplitCursor::Yaml);
                        write_split_result(
                            result,
                            comments,
                            split_expr,
                            SplitPosition {
                                output_index,
                                origin,
                                first_in_doc: at == 0 || has_split_doc,
                                node: SplitNode(cursor, pristine),
                            },
                            &file_output_config,
                            &mut written_split_files,
                            &mut sink,
                        )?;
                        output_index += 1;
                        // #7036: the result is encoded while it is written, so an error the encoder
                        // raises ends the run here as one the program raised does (#2810): yq opens
                        // the file, fails on it and writes no later one.
                        if written_split_files.run_ended {
                            break 'files;
                        }
                        // halt/halt_error (#791) outranks writing any
                        // further split files or evaluating any
                        // further documents/inputs/files.
                        if !halted_before_batch && sink.halted().is_some() {
                            break 'files;
                        }
                    }
                }
                if sink.halted().is_some() {
                    break 'files;
                }
                // #2810: yq stops writing at the first error, so a later file is not read.
                if sink.ends_run_since(0) {
                    break 'files;
                }
            }
            report_unreadable_file_after(&sink);
        }
    } else if args.null_input {
        // Handle --null-input. No source to resolve `Auto` against
        // (#1493): real yq's own `-o=auto` here still defaults to Yaml
        // (confirmed live), matching `Self::for_source`'s "nothing to
        // match" arm.
        let output_config = output_config.for_source(&args, InputFormat::Yaml);
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        let unshared = unshared_document_scope(&program.expr, || true);
        let results = evaluate_input(&OwnedValue::Null, &program.expr, &mut sink)?;
        drop(unshared);
        // #5439: a `load` over a null input still prints what the file it read looked like.
        let null_tree = (results.len() == 1
            && matches!(results[0], OwnedValue::Array(_) | OwnedValue::Object(_))
            && reshape_presentation::needed(&program.expr))
        .then(|| {
            reshape_presentation::trace(&program.expr, &(OwnedValue::Null, CommentTree::empty()))
        })
        .flatten()
        .filter(|(traced, _)| *traced == results[0])
        // patchcov: coverage tolerate reason="unreachable: run_yq_inner clears args.null_input before this branch (#7052: -n runs as an empty stdin), so this --null-input route has no caller"
        .map(|(_, mut tree)| {
            // #8273: as `evaluate_yaml_cursor_core` holds a replayed tree's aliases.
            if holds_alias_mark(&tree) {
                enforce_anchor_soundness(&results[0], &mut tree, output_config.sort_keys);
            }
            tree
        });
        // patchcov: coverage end
        for result in results {
            let split_separator =
                split_doc_state.write_separator(&mut writer, &output_config, false)?;
            any_truthy |= !jq::yq_owned_no_match(&result); // patchcov: coverage tolerate-line reason="unreachable: run_yq_inner clears args.null_input before this branch (#7052: -n runs as an empty stdin), so this --null-input route has no caller"
            output_value(
                &mut writer,
                &result,
                null_tree.as_ref().unwrap_or(&CommentTree::empty()),
                &output_config,
                split_separator,
            )?;
        }
    } else if args.raw_input {
        // Handle --raw-input: read each line as a string instead of
        // parsing as YAML. Same "nothing to resolve `Auto` against" case
        // as `--null-input` above (#1493) -- a raw line is never
        // parsed/detected as YAML or JSON.
        let output_config = output_config.for_source(&args, InputFormat::Yaml);
        let input_content = if input_files.is_empty() {
            read_stdin_string()?
        } else {
            let mut content = String::new();
            for (file_index, file_path) in input_files.iter().enumerate() {
                let file_content = if is_stdin_file_argument(Path::new(file_path)) {
                    String::from_utf8(read_stdin_file_argument(file_index)?)
                        .context("failed to read from stdin")?
                } else {
                    std::fs::read_to_string(file_path)
                        .with_context(|| format!("failed to read file: {file_path}"))?
                };
                content.push_str(&file_content);
            }
            content
        };

        let mut split_doc_state = SplitDocState::new(has_split_doc);
        if args.slurp {
            // yq -R -s (jq semantics): the entire input (all files
            // concatenated) becomes a single string; no line splitting and
            // no array wrap.
            let slurped = OwnedValue::String(input_content.into());
            let results = evaluate_input(&slurped, &program.expr, &mut sink)?;
            for result in results {
                let split_separator =
                    split_doc_state.write_separator(&mut writer, &output_config, false)?;
                any_truthy |= !jq::yq_owned_no_match(&result);
                let tree = tree_with_tostring_styles(&result, args.pretty_print);
                output_value(&mut writer, &result, &tree, &output_config, split_separator)?;
            }
        } else {
            // Without --slurp, process each line independently
            for line in input_content.lines() {
                let input = OwnedValue::String(line.to_string().into());
                let results = evaluate_input(&input, &program.expr, &mut sink)?;
                for result in results {
                    let split_separator =
                        split_doc_state.write_separator(&mut writer, &output_config, false)?;
                    any_truthy |= !jq::yq_owned_no_match(&result);
                    let tree = tree_with_tostring_styles(&result, args.pretty_print);
                    output_value(&mut writer, &result, &tree, &output_config, split_separator)?;
                }
                // halt/halt_error (#791) outranks evaluating any further lines.
                if sink.halted().is_some() {
                    break;
                }
            }
        }
    } else if args.slurp {
        // Handle --slurp: collect all documents from all inputs into an array

        // Collect input sources. `--front-matter` (extract only here; process
        // mode is rejected above since a slurped array can't reattach a body
        // per input file) is applied before validation, since the raw
        // file bytes (e.g. Markdown) aren't valid standalone YAML.
        let (input_sources, validate_exit_code) = gather_input_sources(
            &input_files,
            args.input_format,
            args.front_matter,
            args.validate,
            args.output_format,
            args.eval_all,
            false,
        )?;
        if let Some(code) = validate_exit_code {
            // #1564: --slurp combines every source into one array (see
            // below), so a partial set can't stand in for "the slurped
            // array of every file" -- bail before evaluating anything,
            // unlike the per-file-independent paths this issue fixes.
            return Ok(code);
        }

        if can_slurp_fast_path {
            // M2 streaming fast path (#478): stream each source's document
            // cursor(s) directly into one combined YAML sequence, skipping
            // the OwnedValue DOM. `evaluate_input`'s JSON round-trip below
            // would otherwise re-collapse duplicate mapping keys even if the
            // initial conversion into it didn't (the array-builder step
            // has its own `IndexMap`-backed collapse).
            //
            // Two-phase: parse every source into an owned `(bytes, YamlIndex)`
            // pair first, so all sources stay alive together — `YamlCursor`
            // borrows both `text` and `index` with the same lifetime, so
            // cursors from different sources can't be collected into one
            // `Vec` unless their backing bytes/index all outlive that `Vec`.
            let mut parsed_sources: Vec<(Vec<u8>, YamlIndex<Vec<u64>>)> =
                Vec::with_capacity(input_sources.len());
            for (bytes, _format, _, after_bom, file_index) in input_sources {
                enter_gathered_front_matter(file_index);
                // #2276: no `mark_json_sourced()` call here anymore --
                // `can_slurp_fast_path` now requires `!any_input_is_json`
                // (see its own doc comment), so every source reaching this
                // branch is genuine YAML; `_format` is unused here for that
                // reason (still threaded through so the loop's tuple shape
                // matches `input_sources`'s own type unchanged).
                // No `suppress_header_doc_markers` here (#2795): a slurped
                // array streams its documents as elements, never as
                // documents, so no header is ever printed on this path.
                let mut index = build_yq_source(&bytes, after_bom)
                    .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008
                parsed_sources.push((bytes, index));
            }

            let mut cursors = Vec::new();
            let mut global_doc_index: usize = 0;
            for (bytes, index) in &parsed_sources {
                let root = index.root(bytes);
                match root.value() {
                    YamlValue::Sequence(mut docs) => {
                        while let Some((cursor, rest)) = docs.uncons_cursor() {
                            let should_process = args
                                .document
                                .is_none_or(|target| global_doc_index == target);
                            if should_process {
                                cursors.push(cursor);
                            }
                            global_doc_index += 1;
                            docs = rest;
                        }
                    }
                    _ => {
                        // Defensive fallback only, matching the stdout/inplace
                        // M2 paths: the root cursor always reports the virtual
                        // document sequence, so real documents go through the
                        // Sequence arm above.
                        let should_process = args
                            .document
                            .is_none_or(|target| global_doc_index == target);
                        if should_process {
                            if let Some(doc_cursor) = root.first_child() {
                                cursors.push(doc_cursor);
                            }
                        }
                        global_doc_index += 1;
                    }
                }
            }

            if args.exit_status {
                // `--slurp '.'` always yields exactly one (array) result, and
                // a non-empty array is truthy regardless of its elements —
                // matching jq/yq `-e` semantics for arrays.
                any_truthy = true;
            }
            // Colorize-as-it-streams (#748, extended to `--slurp` by #809, to
            // `-o=json` by #1577, streamed by #808): `stream_yaml_sequence`/
            // `stream_json_sequence` are both generic over `core::fmt::Write`,
            // so each slots into `stream_maybe_colored` unmodified.
            let streamed_ok = if output_config.output_format == OutputFormat::Json {
                stream_or_report(
                    &mut writer,
                    output_config.use_color,
                    terminator_from_config(&output_config),
                    &mut sink,
                    ColorSyntax::Json,
                    |sink| {
                        json_ascii!(output_config.ascii_output, sink, |out| {
                            stream_json_sequence(
                                cursors.iter().copied(),
                                out,
                                0,
                                json_indent_spaces,
                                indent_unit,
                                sort_keys,
                            )
                        })
                    },
                )?
            } else {
                // No result ended here -- `write_terminator` below
                // writes directly, after the colored text (#1708).
                stream_or_report(
                    &mut writer,
                    output_config.use_color,
                    terminator_from_config(&output_config),
                    &mut sink,
                    ColorSyntax::Yaml,
                    |out| {
                        stream_yaml_sequence(
                            cursors.iter().copied(),
                            out,
                            0,
                            yaml_indent.width,
                            indent_unit,
                            sort_keys,
                        )
                    },
                )?
            };
            // #1701: this fast path streams straight to `&mut writer`
            // (like `stream_cursor!`'s own identity branch), so it needs
            // the same `Terminator`-based write instead of a hardcoded
            // `writeln!` -- confirmed live that `--slurp -0`
            // still emitted a bare newline here before this
            // fix, unlike the `stream_cursor!`-based fast paths this same
            // issue's title names. Skipped when the stream was cut short by a
            // decode failure (#1615) -- the diagnostic is already on stderr
            // and there is no complete result for a terminator to close.
            if streamed_ok {
                write_terminator(&mut writer, &output_config)?;
            }
        } else {
            // #1493: resolve `Auto` against the uniform format of every
            // source, if they all agree (confirmed live: an all-JSON slurp
            // renders JSON, an all-YAML slurp renders YAML). A genuinely
            // mixed-format slurp falls back to Yaml, the same "nothing
            // single to match" treatment as `--null-input` above -- real
            // yq's own mixed-format `-o=auto --slurp` renders each element
            // in its own source format, a much deeper per-element behavior
            // this fix doesn't attempt to replicate (pinned as a known gap
            // in the test suite).
            let mut source_formats = input_sources
                .iter()
                .map(|(_, format, ..)| output_basis_format(&args, &input_files, *format));
            let uniform_format = match source_formats.next() {
                Some(first) if source_formats.all(|f| f == first) => first,
                _ => InputFormat::Yaml,
            };
            let output_config = output_config.for_source(&args, uniform_format);

            let mut all_docs: Vec<OwnedValue> = Vec::new();

            // Parse all inputs and collect documents
            let mut global_doc_index: usize = 0;
            for (bytes, format, _, after_bom, file_index) in &input_sources {
                enter_gathered_front_matter(*file_index);
                // #2276: `parse_input_m2_parity`, not plain `parse_input` --
                // this is `--slurp`'s own DOM fallback, reached exactly
                // when its M2 fast path declines JSON-sourced input.
                let inputs = parse_input_m2_parity(bytes, *format, *after_bom)?;
                for input in inputs {
                    // Apply --doc filter if specified
                    if let Some(target_doc) = args.document {
                        if global_doc_index == target_doc {
                            all_docs.push(input);
                        }
                    } else {
                        all_docs.push(input);
                    }
                    global_doc_index += 1;
                }
            }

            // Create slurped array and evaluate
            let slurped = OwnedValue::array_from(all_docs);
            let results = evaluate_input(&slurped, &program.expr, &mut sink)?;
            let mut split_doc_state = SplitDocState::new(has_split_doc);
            for result in results {
                let split_separator =
                    split_doc_state.write_separator(&mut writer, &output_config, false)?;
                any_truthy |= !jq::yq_owned_no_match(&result);
                let tree = tree_with_tostring_styles(&result, args.pretty_print);
                output_value(&mut writer, &result, &tree, &output_config, split_separator)?;
            }
        }
    } else if args.inplace {
        // Handle --inplace: process the file and write back to it. Several files are the
        // stdout run, written to the first of them (#9042).
        if input_files.is_empty() {
            anyhow::bail!("--inplace requires at least one file argument");
        }
        // #4367: yq reads `-` as stdin, which has no file to write back to; it does not count as
        // one (`yq -i . -`: "write in place flag only applicable when giving an expression and
        // at least one file"). Refusing it also stops the result being written to a file named `-`.
        if input_files
            .iter()
            .any(|file| is_stdin_file_argument(Path::new(file)))
        {
            anyhow::bail!(
                "write in place flag only applicable when giving an expression and at least one file"
            );
        }

        let mut global_doc_index: usize = 0;
        let run_input_format = resolve_run_input_format(args.input_format, &input_files);
        // #8204: the documents after a failed one are still edited (#1615), but yq stops at
        // that first error, so it is the only one printed.
        sink.print_through_first_program_error();
        // #8252: nothing is written when the run fails, so the output waits here until it is
        // over. Under `-e` yq also writes nothing when no result is a match (#8171).
        let mut held_back: Option<(&Path, Vec<u8>)> = None;
        for (file_index, file_path) in input_files.iter().enumerate() {
            // #2427: `file_index` is a per-file constant on this path -- each
            // file is evaluated independently, so there is no combined
            // array whose top-level index could stand in for it. Real yq
            // stamps the number on every node as it decodes the file
            // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
            // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
            // on both binaries because of it.
            let path = Path::new(file_path);
            if is_drained_stdin_file_argument(path) {
                continue;
            }
            // #4394: the first file's extension decides for all of them.
            let resolved_format = run_input_format;
            let file_bytes = read_file(path, file_index)?;
            let raw_bom = front_matter::leading_bom_len(&file_bytes) > 0;
            let Some((raw_bytes, resolved_format, had_bom)) = read_input_noting_empty_document(
                file_bytes,
                resolved_format,
                &input_files,
                file_index,
                args.front_matter.is_some(),
                glue_leading_marker_for(args.eval_all, file_index),
            ) else {
                continue;
            };
            // #5721: entered once the file is read, which is when the run learns whether
            // its document is the synthesized empty one (that has no file to name).
            let _file_index_scope = file_index_scope_for(file_index);
            // #8172: where this file's documents start in `--doc`'s run-wide count.
            let first_doc_of_file = global_doc_index;
            let (input_bytes, format, front_matter_body) = apply_front_matter(
                raw_bytes,
                resolved_format,
                args.front_matter,
                file_path,
                raw_bom,
            )?;
            // #1616: `-i` rewrites the file with the substitution only when
            // its output is JSON.
            let input_bytes = substitute_json_utf8(input_bytes, format, args.output_format);
            if let Some(code) =
                yaml_validate_guard(&input_bytes, format, args.validate, Some(file_path))
            {
                return Ok(code);
            }

            // #3463: a YAML-sourced file with a complex mapping key would be
            // written back with that key spelled `""`. Refused before either
            // route runs, so the file stays byte-identical.
            if format != InputFormat::Json {
                refuse_yaml_complex_keys_for_inplace(&input_bytes, file_path, had_bom)?;
            }

            // #1615: a decode failure must leave the file byte-identical, the
            // way the *materializing* `--inplace` path already does (`-i '.a =
            // 5'` on an undecodable scalar raises and does not touch the file)
            // and the way real yq does on every filter. The streamed path
            // reports through `sink` and keeps going, so it would otherwise
            // reach the `fs::write` below and commit a truncated buffer --
            // strictly worse than the silent `b: ""` this whole change
            // replaces, because it destroys the user's own data. Compared
            // rather than a bool so *any* diagnostic raised while building
            // this file's buffer protects it, not only the streamed ones.
            let reports_before_file = sink.report_count();
            // Reset per file, not just per run: `--inplace` keeps editing the
            // remaining files after one fails, so a flag left set by an
            // earlier file would break the *next* file's document loop on its
            // first iteration -- committing a buffer holding only that file's
            // first document and silently dropping the rest. (The stdout paths
            // need no such reset: their truncation break leaves the whole run
            // via `break 'm2_files`, and the stdin branch has no file loop at
            // all.)
            stream_truncated.set(false);
            stream_emitted_string.set(false);

            // `--inplace` never writes ANSI to disk (#809): shadow
            // `output_config` for the rest of this file's write so the DOM
            // branch below sees `use_color: false` regardless of `-C` (the
            // fast-path branch instead passes `false` explicitly as
            // `stream_cursor!`'s `$use_color` argument — a bare
            // `output_config.use_color` reference inside that macro would
            // resolve against the *original*, unshadowed binding, since
            // `output_config` already existed when the macro was defined).
            // Forcing color off here also closes a live bug: compact mode
            // (`-I0`) already took the fast path unconditionally (the
            // `compact ||` gate short-circuits before color is checked),
            // and nothing forced color off on that path, so
            // `-C -I0 --inplace` wrote raw ANSI bytes straight into the
            // file. Also resolves `Auto` against this file's own format
            // (#1493) -- the fast paths above require `output_format ==
            // Json`/`== Yaml` exactly, so `Auto` always reaches this slow
            // DOM branch regardless, same pre-existing scope limit as
            // `--slurp`'s fast path.
            let mut output_config =
                output_config.for_source(&args, output_basis_format(&args, &input_files, format));
            output_config.use_color = false;

            // halt/halt_error (#791): tracks whether any *real* evaluated
            // content (not a speculatively pre-written `---` separator or
            // front-matter fence) made it into `output_buffer`, so the
            // write-back guard below can tell "this file was never really
            // considered" apart from "the buffer merely has some bytes in
            // it" — see the guard's own comment for why that distinction
            // matters.
            let (
                mut output_buffer,
                any_real_output,
                // Whether a top-level string result was emitted (#8520).
                emitted_string,
                dom_doc_results,
            ) = if can_inplace_fast_path {
                let mut output_buffer = Vec::new();
                // M2 streaming fast path (#478): stream cursor results
                // directly into this file's buffer, skipping the OwnedValue
                // DOM (and its IndexMap, which cannot represent duplicate
                // mapping keys) the same way the stdout M2 path above does.
                //
                // #2276: no `mark_json_sourced()` call here anymore --
                // `can_inplace_fast_path` now requires `!any_input_is_json`
                // (see its own doc comment), so `format` is never `Json`
                // for any file reaching this branch.
                let mut index = build_yq_source_with_controls(
                    &input_bytes,
                    had_bom,
                    !glue_leading_marker_for(args.eval_all, file_index),
                )
                .map_err(|e| anyhow::anyhow!("YAML parse error in {file_path}: {e}"))?;
                index.render_merges_through_aliases_only(); // #4987, see the stdin site
                note_synthesized_empty(&mut index); // #5008
                let root = index.root(&input_bytes);

                {
                    let mut buf_writer = BufWriter::new(&mut output_buffer);
                    // `---` separators start fresh per file, unlike the
                    // stdout path where they persist across all input files.
                    let mut yaml_doc_streamed = false;

                    match root.value() {
                        YamlValue::Sequence(mut docs) => {
                            while let Some((cursor, rest)) = docs.uncons_cursor() {
                                let should_process = args
                                    .document
                                    .is_none_or(|target| global_doc_index == target);
                                // Counted before the breaks below, so a halted document is this
                                // file's for the `--doc` check at the write-back (#8172).
                                global_doc_index += 1;
                                if should_process {
                                    stream_cursor!(
                                        cursor,
                                        &mut buf_writer,
                                        can_inplace_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        false,
                                        output_config
                                    );
                                    // halt/halt_error (#791): matches the DOM
                                    // `--inplace` branch below — stop
                                    // streaming further documents into this
                                    // file, but still let the shared
                                    // write-back logic after this `if`/`else` run, so
                                    // the prefix already streamed is still
                                    // committed to disk.
                                    if sink.halted().is_some() {
                                        break;
                                    }
                                    // #1615: same reasoning as the halt break
                                    // above. Once a document has been cut off
                                    // mid-value there is no newline to close
                                    // it, so continuing would weld the next
                                    // document's `---` onto the truncated
                                    // line. The buffer is discarded by the
                                    // write-back guard either way; stopping
                                    // keeps it from growing a fabricated
                                    // value first.
                                    if stream_truncated.get() {
                                        break;
                                    }
                                }
                                docs = rest;
                            }
                        }
                        _ => {
                            // Single document case. See the stdout M2 path's
                            // identical fallback above: the root cursor
                            // always reports the virtual document sequence,
                            // so real documents go through the Sequence arm.
                            let should_process = args
                                .document
                                .is_none_or(|target| global_doc_index == target);
                            if should_process {
                                if is_identity {
                                    // #1615: a bare `map_err(|_| "Write
                                    // error")` here would collapse a `Decode`
                                    // into exactly the message-less error
                                    // `StreamFailure` exists to escape -- and
                                    // would leave `sink` unmarked, so the
                                    // write-back guard above would still
                                    // commit the truncated buffer.
                                    let streamed = if can_inplace_yaml_fast_path {
                                        root.stream_yaml_document(
                                            &mut FmtWriter(&mut buf_writer),
                                            yaml_indent,
                                            sort_keys,
                                        )
                                    } else {
                                        json_ascii!(
                                            output_config.ascii_output,
                                            &mut FmtWriter(&mut buf_writer),
                                            |out| root.stream_json_document(
                                                out,
                                                json_indent,
                                                sort_keys
                                            )
                                        )
                                    };
                                    match streamed {
                                        Ok(()) => {}
                                        Err(StreamFailure::Decode(e)) => {
                                            report_stream_decode_failure(&mut sink, &e);
                                        }
                                        Err(StreamFailure::Fmt) => {
                                            anyhow::bail!("Write error")
                                        }
                                    }
                                    write_terminator(&mut buf_writer, &output_config)?;
                                    // patchcov: coverage tolerate reason="unreachable: this whole `_ =>` arm is dead code -- `root.value()` always reports the virtual document sequence, so single-document YAML never falls through here (documented above, verified in d4c03a6ca); only the formatting changed when `is_falsy()` dropped its `JsonConvention` parameter (#3222)"
                                    if args.exit_status {
                                        any_truthy |=
                                            root.first_child().is_some_and(|c| !c.is_falsy());
                                    }
                                    // patchcov: coverage end
                                } else if let Some(doc_cursor) = root.first_child() {
                                    stream_cursor!(
                                        doc_cursor,
                                        &mut buf_writer,
                                        can_inplace_yaml_fast_path,
                                        &mut yaml_doc_streamed,
                                        false,
                                        output_config
                                    );
                                }
                            }
                            global_doc_index += 1;
                        }
                    }
                    buf_writer.flush()?;
                }
                // This branch never pre-writes speculative separator/fence
                // bytes (front matter forces the DOM branch below, and its
                // own `---` separators are only emitted after a document has
                // actually streamed real content), so the buffer's emptiness
                // already reflects whether any real output happened.
                let any_real_output = !output_buffer.is_empty();
                (
                    output_buffer,
                    any_real_output,
                    stream_emitted_string.get(),
                    None,
                )
            } else {
                // Two routes to the same `Vec<Vec<ResultWithComments>>`,
                // picked by the file's *resolved* format (#1349).
                //
                // A YAML-sourced file goes through
                // `evaluate_yaml_direct_filtered`, the cursor-native
                // evaluator the stdout path has always used, so `--inplace`
                // finally preserves what every other route does: comments,
                // flow style, anchor marks, and #711's alias value sync.
                // Before this, `-i '.a = 99'` on `a: &x 1\nb: *x` wrote
                // `b: 1` where the identical query on stdout wrote `b: *x` --
                // the same filter silently producing a different *value*
                // depending on whether it edited the file or printed it.
                //
                // JSON-sourced files deliberately stay on the materializing
                // `parse_input_m2_parity` route. `evaluate_yaml_direct_filtered`
                // builds a `YamlIndex`, which accepts `[1,]` as a YAML flow
                // sequence, so rerouting them would reopen exactly the hole
                // #2276 closed (see
                // `test_yq_inplace_fast_path_rejects_trailing_comma_leaves_file_untouched_2276`).
                // JSON carries no comments, anchors or block style, so it
                // gives up nothing by staying put.
                let (doc_results, is_multi_doc) = if format == InputFormat::Json {
                    // #2276: `parse_input_m2_parity`, not plain `parse_input`
                    // -- this is `--inplace`'s own DOM fallback, reached
                    // exactly when its M2 fast path declines JSON-sourced
                    // input.
                    let inputs = parse_input_m2_parity(&input_bytes, format, had_bom)?;
                    // Count matching docs for multi-doc separator logic
                    let matching_docs: usize = if let Some(target_doc) = args.document {
                        usize::from(
                            (global_doc_index..global_doc_index + inputs.len())
                                .contains(&target_doc),
                        )
                    } else {
                        inputs.len()
                    };
                    let mut collected = Vec::new();
                    for (local_idx, input) in inputs.iter().enumerate() {
                        let current_doc_index = global_doc_index + local_idx;
                        // Apply --doc filter if specified
                        if let Some(target_doc) = args.document {
                            if current_doc_index != target_doc {
                                continue;
                            }
                        }
                        // JSON has no alias.
                        let _unshared = unshared_document_scope(&program.expr, || true);
                        let results = evaluate_input(input, &program.expr, &mut sink)?;
                        // A JSON-sourced result has no presentation to carry:
                        // the empty tree is exactly what `output_value`
                        // received here before #1349.
                        collected.push(
                            results
                                .into_iter()
                                .map(|v| (v, CommentTree::empty()))
                                .collect::<Vec<ResultWithComments>>(),
                        );
                        // halt/halt_error (#791): evaluate no further
                        // documents in this file. `evaluate_yaml_direct_filtered`
                        // makes the same check internally for the YAML arm.
                        if sink.halted().is_some() {
                            break;
                        }
                    }
                    global_doc_index += inputs.len();
                    (collected, matching_docs > 1)
                } else {
                    // #1749's colliding-key guard. Since #2519 the
                    // cursor-native evaluator raises on a complex-key
                    // collision itself wherever it materializes the
                    // mapping; this walk covers the filters that merge the
                    // keys *before* any display-keyed map exists
                    // (`to_entries | from_entries`) -- see the function's
                    // own doc comment.
                    //
                    // Keys only, no values: the cursor-native route
                    // materializes each result itself and raises any
                    // value-level decode error on its own, so this walk has
                    // nothing to add there. An earlier cut reused
                    // `parse_input_m2_parity` for this instead and paid a
                    // second full materialization of the document for it --
                    // 2.1x slower and 2.9x peak RSS on a 5 MB file.
                    validate_yaml_display_keys(&input_bytes, had_bom)?;

                    let _json_out = JsonOutputModeGuard::enter(
                        output_config.output_format == OutputFormat::Json,
                    );
                    let (collected, num_docs) = evaluate_yaml_direct_filtered(
                        &input_bytes,
                        &program.expr,
                        // `doc_filter`'s `(target, global_offset)` is exactly
                        // the `--doc` arithmetic the JSON arm above does by
                        // hand.
                        args.document.map(|target| (target, global_doc_index)),
                        &mut sink,
                        DirectEvalOptions {
                            need_comments: output_config.output_format == OutputFormat::Yaml,
                            strip_style: args.pretty_print,
                            sort_keys: output_config.sort_keys,
                            mark_json_sourced: false,
                            stop_at_error: false,
                            after_bom: had_bom,
                            controls_no_head: !glue_leading_marker_for(args.eval_all, file_index),
                            print_to_bad_document: false,
                        },
                    )?;
                    global_doc_index += num_docs;
                    // Documents that produced no results are dropped by
                    // `evaluate_yaml_direct_filtered`, so this counts
                    // documents that will actually emit -- the same measure
                    // the stdout DOM path uses for its own separators.
                    let is_multi_doc = collected.len() > 1;
                    (collected, is_multi_doc)
                };

                // `--front-matter=process`: the opening `---` is part of the text read, and the
                // closing line + body are appended after the readback check below (#6910, #8520).
                let outcome = render_inplace_doc_results(
                    &doc_results,
                    &InplaceDocRender {
                        is_multi_doc,
                        has_split_doc,
                        has_front_matter_body: front_matter_body.is_some(),
                        output_config: &output_config,
                        args_output_format_is_yaml: args.output_format == OutputFormat::Yaml,
                    },
                )?;
                any_truthy |= outcome.any_truthy;
                (
                    outcome.buffer,
                    outcome.any_real_output,
                    outcome.emitted_string,
                    Some((doc_results, is_multi_doc)),
                )
            };

            // #8172: a file holding no document `--doc` selects keeps its bytes.
            let holds_selected_doc = args
                .document
                .is_none_or(|target| (first_doc_of_file..global_doc_index).contains(&target));
            let will_hold_back = (any_real_output || sink.halted().is_none())
                && sink.report_count() == reports_before_file
                && holds_selected_doc;
            // #8520: ADR-0018 rule 4(a) — check the rendered YAML (front matter only under
            // `--front-matter=process`, before the closing fence and body are appended below) when
            // at least one top-level string was emitted under default `--unwrapScalar`. If it does
            // not read back, re-render as `--unwrapScalar=false` would and refuse to write if that
            // still fails.
            if check_inplace_yaml_readback
                && emitted_string
                && will_hold_back
                && !output_buffer.is_empty()
                && YamlIndex::build_yq(&output_buffer).is_err()
            {
                let _wrap_guard = WrapScalarsGuard::enable();
                let rewritten = match dom_doc_results {
                    Some((doc_results, is_multi_doc))
                        if format == InputFormat::Json
                            || !is_m2_streamable
                            || args.pretty_print =>
                    {
                        render_inplace_doc_results(
                            &doc_results,
                            &InplaceDocRender {
                                is_multi_doc,
                                has_split_doc,
                                has_front_matter_body: front_matter_body.is_some(),
                                output_config: &output_config,
                                args_output_format_is_yaml: true,
                            },
                        )?
                        .buffer
                    }
                    _ => {
                        // Pure YAML navigation (either the M2 fast path, or `--front-matter` /
                        // `-c` with a navigation filter): re-evaluate with `WRAP_SCALARS` enabled
                        // so navigated scalars keep their original YAML style (`"*e0"`, `|-`, ...),
                        // matching `--unwrapScalar=false`.
                        let mut re_sink = ErrorSink::default();
                        let (collected, _) = evaluate_yaml_direct_filtered(
                            &input_bytes,
                            &program.expr,
                            args.document.map(|target| (target, first_doc_of_file)),
                            &mut re_sink,
                            DirectEvalOptions {
                                need_comments: true,
                                strip_style: args.pretty_print,
                                sort_keys: output_config.sort_keys,
                                mark_json_sourced: false,
                                stop_at_error: false,
                                after_bom: had_bom,
                                controls_no_head: !glue_leading_marker_for(
                                    args.eval_all,
                                    file_index,
                                ),
                                print_to_bad_document: false,
                            },
                        )?;
                        if re_sink.hit() {
                            anyhow::bail!(
                                "cannot write in-place output to {file_path}: failed to re-render with --unwrapScalar=false"
                            );
                        }
                        let is_multi_doc = collected.len() > 1;
                        render_inplace_doc_results(
                            &collected,
                            &InplaceDocRender {
                                is_multi_doc,
                                has_split_doc,
                                has_front_matter_body: front_matter_body.is_some(),
                                output_config: &output_config,
                                args_output_format_is_yaml: true,
                            },
                        )?
                        .buffer
                    }
                };
                if let Err(err) = YamlIndex::build_yq(&rewritten) {
                    anyhow::bail!(
                        "cannot write in-place output to {file_path}: rendered YAML does not read back even with --unwrapScalar=false ({err})"
                    );
                }
                output_buffer = rewritten;
            }

            // An empty body is a front matter that nothing closes: the closing line is never empty.
            if let Some(body) = front_matter_body.as_ref().filter(|body| !body.is_empty()) {
                // The body starts with the closing line, written as the input had it (#6910).
                output_buffer.extend_from_slice(body);
            }

            // Write the output back to the file — unless a `halt`/
            // `halt_error` fired before this file produced any *real* output
            // at all. A halt aborts the whole process; this file was never
            // fully considered, so leaving its original content in place is
            // safer than truncating it to reflect an evaluation that never
            // really finished (#791) — `halt` used as an early-exit guard
            // clause is a natural way to trigger this under `-i`.
            //
            // Gated on `any_real_output`, not `output_buffer.is_empty()`:
            // the DOM branch above can pre-write a `--front-matter=process`
            // fence into `output_buffer` before evaluating the document that
            // follows it, so a halt with zero real output can still leave
            // the buffer non-empty. Checking emptiness directly would let
            // that speculative prefix defeat this guard and truncate the
            // file down to just the prefix. (The multi-doc `---` separator
            // is no longer speculative — it's written only after a document
            // has actually produced its first output, same as the M2 fast
            // path above.)
            //
            // Deliberately narrower than "output is empty": real yq (v4.53.3,
            // verified live) truncates a file to reflect a filter that
            // legitimately produces no output for it, e.g. `-i 'select(false)'`
            // or `-i 'del(.)'` both empty the file — so only a halt gets this
            // protection, not ordinary empty output. This is a deliberate,
            // tested product choice for `-i` specifically (see
            // `test_inplace_halt_before_any_output_does_not_truncate_file`
            // and its neighbors): unlike every other halt-propagation fix in
            // this codebase, "should halt-caused emptiness in one document
            // of a file still truncate the file because an earlier document
            // legitimately produced nothing" is not dictated by any jq
            // semantics `halt`/`halt_error` must uphold — mikefarah/yq (the
            // real-yq oracle used elsewhere in this codebase) does not even
            // parse `halt`/`if`/`then`/`end` the same way, so there is no
            // external contract to defer to here, only this project's own
            // considered choice to err toward preserving user data whenever
            // a halt is involved.
            // #1615 adds the `report_count` term; see `reports_before_file`.
            // #8172: a file holding no document `--doc` selects keeps its bytes.
            if will_hold_back {
                held_back = Some((path, output_buffer));
            }
        }
        // #8252: an error anywhere in the run, or `-e` finding no match, writes no file. A run
        // that stopped on an error before this point (a file that cannot be read or parsed, an
        // output it cannot encode) never gets here, so it writes none either.
        if !sink.hit() && !found_no_match(args.exit_status, any_truthy) {
            if let Some((file, bytes)) = held_back {
                write_in_place(file, &bytes)?;
            }
        }
    } else {
        // Standard path: evaluate inputs. Both YAML and JSON input go
        // through `evaluate_yaml_direct_filtered`'s cursor-native evaluator
        // (#1398) -- see its own doc comment for why.

        // Collect input sources with their bytes and formats. `--front-matter`
        // is applied before validation, since the raw file bytes (e.g.
        // Markdown) aren't valid standalone YAML; `process` mode's body is
        // carried alongside each source for reattachment in the output loop
        // below.
        let (input_sources, validate_exit_code) = match eval_all_pregathered.take() {
            Some(gathered) => gathered,
            None => gather_input_sources(
                &input_files,
                args.input_format,
                args.front_matter,
                args.validate,
                args.output_format,
                args.eval_all,
                !args.eval_all,
            )?,
        };
        // #1564: each file's results are collected/emitted independently
        // of the others (the two loops below) -- process whatever passed
        // and report the failure once done, instead of losing every
        // earlier file's already-valid output the way this path used to.
        deferred_validate_exit_code = validate_exit_code;

        // Process all inputs first to collect results, then determine multi-doc status
        // This avoids double-parsing YAML for document counting
        // Each entry in all_results is a Vec of document results from one file.
        // Each result carries its parallel CommentTree (issue #710); JSON
        // input has none, so it's paired with CommentTree::empty()
        // internally by `evaluate_yaml_direct_filtered`'s `need_comments`
        // gate below.
        let mut all_results: Vec<Vec<Vec<ResultWithComments>>> = Vec::new();
        // #2427: each file's documents' result origins, where they are read.
        let mut all_origins: Vec<FileOrigins> = Vec::new();
        // #8908: the files whose `--front-matter=process` body is not written, having failed.
        let mut failed_files: Vec<bool> = Vec::new();
        let mut global_doc_index: usize = 0;
        'collect: for (bytes, format, _, after_bom, file_index) in &input_sources {
            enter_gathered_front_matter(*file_index);
            // #2839: see the `'m2_files` loop.
            if stream_tail_error_pending() {
                break;
            }
            // #2427: `file_index` is a per-file constant on this path -- each
            // file is evaluated independently, so there is no combined
            // array whose top-level index could stand in for it. Real yq
            // stamps the number on every node as it decodes the file
            // (`pkg/yqlib/utils.go:60-89`); this scope is succinctly's
            // equivalent, and `yq 'file_index' f1 f2` prints `0` then `1`
            // on both binaries because of it.
            let _file_index_scope = file_index_scope_for(*file_index);
            let dom_origins = per_result_origin.then(|| DomOriginsScope::enter(*file_index));

            // Yaml/Auto and Json both go through the same cursor-native
            // evaluator now (#1398) -- see the matching comment on the
            // `--split-exp` loop above for why (JSON is a YAML subset;
            // routing it through `YamlIndex`/`mark_json_sourced` keeps
            // duplicate-key handling format-independent, unlike the old
            // `parse_input`/`evaluate_input` eager-`OwnedValue` path).
            let doc_filter = args.document.map(|target| (target, global_doc_index));
            let reports_before = sink.report_count();
            // JSON output never reads `CommentTree` (see
            // `output_value`'s JSON branch), so don't build one (#710) --
            // resolved per-source, not the invocation-wide default (#1493:
            // `Auto` must match this source's own format).
            let output_format = resolve_output_format(output_config.output_format, *format);
            let need_comments = output_format == OutputFormat::Yaml;
            let _json_out = JsonOutputModeGuard::enter(output_format == OutputFormat::Json);
            let evaluated = evaluate_yaml_direct_filtered(
                bytes,
                &program.expr,
                doc_filter,
                &mut sink,
                DirectEvalOptions {
                    need_comments,
                    strip_style: args.pretty_print,
                    sort_keys: output_config.sort_keys,
                    mark_json_sourced: *format == InputFormat::Json,
                    stop_at_error: true,
                    after_bom: *after_bom,
                    controls_no_head: !glue_leading_marker_for(args.eval_all, *file_index),
                    print_to_bad_document: !args.eval_all,
                },
            );
            let (doc_results, num_docs) = match evaluated {
                Ok(done) => done,
                Err(error) => {
                    // #9173: the files before this one still print.
                    let file = input_files.get(*file_index).map(String::as_str);
                    defer_later_file_error(error, file, !all_results.is_empty())?;
                    break 'collect;
                }
            };
            global_doc_index += num_docs;
            all_results.push(doc_results);
            failed_files.push(sink.report_count() > reports_before);
            all_origins.push(
                dom_origins
                    .as_ref()
                    .map(|_| DomOriginsScope::take_documents())
                    .unwrap_or_default(),
            );
            // halt/halt_error (#791) outranks evaluating any further
            // files — whatever was collected so far still prints below.
            if sink.halted().is_some() {
                break 'collect;
            }
            // #2810: real yq reads no further after an error the program raised; what the earlier
            // documents produced still prints.
            if sink.ends_run_since(0) {
                break 'collect;
            }
        }

        report_unreadable_file_after(&sink);

        // Count total documents from collected results (after filtering)
        let total_docs: usize = all_results.iter().map(std::vec::Vec::len).sum();
        let is_multi_doc = total_docs > 1;

        // Output all results with proper separators
        // For split_doc: add --- BETWEEN each result (not before first)
        // For regular multi-doc: add --- BETWEEN each YAML-resolved
        // document's results (not before the first -- `any_yaml_doc_output`
        // below, #1493 review: a pre-existing gap in this "standard"/slow
        // path specifically, only now reachable with `output_format ==
        // Yaml` for real, since any invocation that would have hit it
        // before either took the M2 fast path instead (which already
        // tracks this correctly, see `yaml_doc_streamed` in the fast-path
        // arm above) or -- for `-o=auto` specifically, pre-#1493 -- never
        // satisfied the `Yaml` check here at all).
        // For --front-matter=process: each file's own leading/closing ---
        // fences wrap its transformed front matter, followed by its
        // untouched body (carried alongside `input_sources`, gathered above).
        let mut split_doc_state = SplitDocState::new(has_split_doc);
        let mut any_yaml_doc_output = false;
        // A front matter that a closing line ends is printed with its body, and without origins.
        let any_body = input_sources
            .iter()
            .any(|(_, _, body, ..)| body.as_ref().is_some_and(|body| !body.is_empty()));
        for (file_idx, doc_results) in all_results.into_iter().enumerate() {
            // #2427: a file after the first printed result's separates every result, not only a
            // document's first.
            let every_result = results_are_input_documents && any_yaml_doc_output;
            let front_matter_body = input_sources
                .get(file_idx)
                .and_then(|(_, _, body, ..)| body.as_ref());
            let later = input_sources
                .get(file_idx)
                .is_some_and(|source| !glue_leading_marker_for(args.eval_all, source.4));
            NO_WRAPPED_EMPTY_LINE.with(|cell| cell.set(later));
            // Per-file `OutputConfig` (#978/#1398's `json_sourced_floats`,
            // #1493's `Auto` resolution) -- both need this specific
            // source's own `InputFormat`, not the invocation-wide default,
            // since `--input-format auto` can mix JSON and YAML sources in
            // one invocation.
            let source_format = input_sources
                .get(file_idx)
                .map_or(InputFormat::Yaml, |(_, format, ..)| *format);
            let file_output_config = output_config.for_source(
                &args,
                output_basis_format(&args, &input_files, source_format),
            );

            let file_origins = all_origins
                .get_mut(file_idx)
                .map(std::mem::take)
                .unwrap_or_default();
            let mut file_origins_iter = file_origins.iter();
            // #8908: yq writes the body after a filter's results, so not when the filter
            // failed (an `-o` encoder that refuses the front matter included) or selected
            // nothing.
            let body_follows = !failed_files.get(file_idx).copied().unwrap_or(false)
                && doc_results.iter().any(|results| !results.is_empty());
            for results in doc_results {
                // #2427: each result is separated by its own document and file, as yq's printer
                // separates it, where the route read them.
                let mut origins = file_origins_iter
                    .next()
                    .flatten()
                    .filter(|origins| origins.len() == results.len())
                    .filter(|_| {
                        per_result_origin
                            && file_output_config.output_format == OutputFormat::Yaml
                            && !output_config.no_doc
                            && !any_body
                    });
                // Add document separator in YAML mode for multi-doc,
                // between YAML-resolved documents only, not before the
                // first one (`any_yaml_doc_output`, see this loop's own
                // comment above) -- resolved per-file, not the
                // invocation-wide default (#1493). Tracked per *this
                // document's own resolved format*, not "any document at
                // all": a mixed-format run's JSON documents never
                // participate in the YAML `---` convention either way
                // (the condition already requires `== Yaml`), so they
                // must not count toward "has the first YAML document
                // already appeared" -- doing so made the separator
                // decision file-*order*-dependent (#1497 review): a
                // YAML document immediately after a JSON one would
                // wrongly get a leading separator, while the same YAML
                // document appearing first would not.
                let wants_doc_separator = origins.is_none()
                    && !has_split_doc
                    && file_output_config.output_format == OutputFormat::Yaml
                    && !output_config.no_doc
                    && is_multi_doc
                    // An empty body is a front matter nothing closes, so nothing else separates it.
                    && front_matter_body.is_none_or(Vec::is_empty)
                    && any_yaml_doc_output;
                // #1709 code review: deferred to `output_value` itself
                // under `-0`, same reason as the `--eval-all`/`--inplace`
                // arms above -- an eager write here can't yet know whether
                // this document's own first result will survive
                // `output_value`'s NUL check.
                let defer_to_nul_check = wants_doc_separator && file_output_config.nul_output;
                let first_has_marker = results
                    .first()
                    .is_some_and(|(result, comments)| prints_own_marker(result, comments));
                if wants_doc_separator && !file_output_config.nul_output && !first_has_marker {
                    writeln!(writer, "---")?;
                }
                if file_output_config.output_format == OutputFormat::Yaml && !defer_to_nul_check {
                    any_yaml_doc_output = true;
                }
                // Only the first result of this document gets a chance at
                // the deferred separator -- `defer_to_nul_check` alone is
                // constant across every result in `results`, so without
                // this, `output_value`'s own successful flush of result 1
                // would flip `any_yaml_doc_output` true in time for result
                // 2's own (unwanted) separator check to fire on it too.
                let mut first_result_in_doc = true;
                for (result, comments) in results {
                    let origin = origins.as_mut().and_then(Iterator::next);
                    let mut origin_separates =
                        origin.is_some_and(|origin| printed_origins.separates(origin));
                    let own_marker = prints_own_marker(&result, &comments);
                    if origin_separates && !file_output_config.nul_output && !own_marker {
                        writeln!(writer, "---")?;
                    }
                    // `split_doc` (#1709 code review) takes priority over
                    // the inter-document separator above when both apply --
                    // matches every other call site's own has_split_doc-
                    // first precedence.
                    let split_separator = split_doc_state.write_separator(
                        &mut writer,
                        &file_output_config,
                        own_marker,
                    )?;
                    any_truthy |= !jq::yq_result_no_match(
                        &result,
                        comments.meta(),
                        args.output_format == OutputFormat::Yaml,
                    );
                    // #2427: every result of a file after the first printed result's.
                    let next_in_document =
                        wants_doc_separator && every_result && !first_result_in_doc;
                    if next_in_document
                        && !defer_to_nul_check
                        && split_separator.is_none()
                        && !own_marker
                    {
                        writeln!(writer, "---")?;
                    }
                    let separator = if origin.is_some() {
                        (origin_separates && file_output_config.nul_output).then_some(
                            DocSeparatorArgs {
                                doc_streamed: &mut origin_separates,
                                no_doc: output_config.no_doc,
                                own_marker,
                            },
                        )
                    } else {
                        split_separator.or_else(|| {
                            (defer_to_nul_check && (first_result_in_doc || next_in_document))
                                .then_some(DocSeparatorArgs {
                                    doc_streamed: &mut any_yaml_doc_output,
                                    no_doc: output_config.no_doc,
                                    own_marker,
                                })
                        })
                    };
                    output_value(
                        &mut writer,
                        &result,
                        &comments,
                        &file_output_config,
                        separator,
                    )?;
                    if let Some(origin) = origin {
                        printed_origins.printed(origin);
                        any_yaml_doc_output = true;
                    }
                    first_result_in_doc = false;
                }
            }
            if let Some(body) = front_matter_body.filter(|body| body_follows && !body.is_empty()) {
                let line_ending = front_matter::body_line_ending(body);
                // The body starts with the closing line, written as the input had it (#6910).
                writer.write_all(body)?;
                if let Some(plan) = into_first_file.as_mut() {
                    plan.bodies_written
                        .extend(input_sources.get(file_idx).map(|source| source.4));
                }
                // A body with no trailing line break would otherwise run
                // straight into the next file's opening fence (or whatever
                // follows), corrupting the stream -- ensure one separates
                // them, matching this body's own line-ending convention. The
                // last file's own text is left as it was, as yq leaves it
                // (#6910).
                if file_idx + 1 < input_sources.len() && !body.ends_with(b"\n") {
                    writer.write_all(line_ending)?;
                }
            }
        }
    }

    writer.flush()?;

    // halt/halt_error (#791) outranks everything below — every branch above
    // stops evaluating further input as soon as it's requested, but still
    // finishes writing whatever output it already had buffered/collected.
    if let Some(code) = sink.halted() {
        drop_stream_tail_error();
        return Ok(code);
    }

    // #1564: a `--validate` failure on a later file, discovered up front
    // during gathering, outranks the normal success/hit/falsy
    // determination below -- but every earlier file that DID pass
    // validation was still processed/emitted above (see
    // `deferred_validate_exit_code`'s own comment). A halt during that
    // processing still wins, same precedence the M2-streaming path
    // already gives it (checked immediately above).
    if let Some(code) = deferred_validate_exit_code {
        return Ok(code);
    }

    Ok(run_exit_code(&sink, args.exit_status, any_truthy))
}

/// The exit code of a run that was not halted. An uncaught error outranks -e: the filter failed,
/// which is not the same as it succeeding with a falsy result (#355 vs #178). yq collapses both
/// to 1, but the diagnostic already went to stderr, so reporting "no matches found" on top of it
/// would be misleading.
fn run_exit_code(sink: &ErrorSink, exit_status: bool, any_truthy: bool) -> i32 {
    // yq stops at an error the program raises, so it never reads as far as the bad input (#8907).
    if sink.ends_run_since(0) {
        drop_stream_tail_error();
    }
    if sink.hit() {
        return DiagStyle::Yq.error_exit_code();
    }

    // yq compat: empty output and all-falsy output are the same failure,
    // reported on stderr with a fixed message and exit 1.
    // A pending bad input is the run's one complaint, and [`run_yq`] makes it.
    if !stream_tail_error_pending() && found_no_match(exit_status, any_truthy) {
        eprintln!("Error: no matches found");
        return exit_codes::FALSE_OR_NULL;
    }

    exit_codes::SUCCESS
}

/// Whether `-e` is on and nothing the run has printed so far is a match: the run then fails with
/// `no matches found`, and `-i` writes no file (#8171).
fn found_no_match(exit_status: bool, any_truthy: bool) -> bool {
    // #6923: under an `-o=<format>` encoder every result is text, so `-e` reads the value the
    // encoder was handed instead.
    exit_status && !jq::output_encoder_saw_truthy().unwrap_or(any_truthy)
}

/// Whether a streamed document value is a YAML string scalar (not a container, null, bool, or
/// number). Used on `-i` fast-path runs to skip `YamlIndex::build_yq` on non-string edits (#8520).
fn document_value_is_string<V: DocumentValue>(v: &V) -> bool {
    !v.is_object()
        && !v.is_array()
        && !v.is_null()
        && !v.is_bool()
        && !v.is_number()
        && v.is_string()
}

/// Whether a streamed [`GenericResult`] emits at least one top-level string result (#8520).
fn generic_result_has_top_level_string<V: DocumentValue>(result: &GenericResult<V>) -> bool {
    match result {
        GenericResult::One(v) => document_value_is_string(v),
        GenericResult::OneCursor(c) => document_value_is_string(&c.value()),
        GenericResult::Many(vs) => vs.iter().any(document_value_is_string),
        GenericResult::ManyCursor(cs) => cs.iter().any(|c| document_value_is_string(&c.value())),
        GenericResult::Owned(o) => matches!(o, OwnedValue::String(_)),
        GenericResult::ManyOwned(os) | GenericResult::Partial(os, _) => {
            os.iter().any(|o| matches!(o, OwnedValue::String(_)))
        }
        GenericResult::LazyKeys { .. }
        | GenericResult::LazyIndexRange(_)
        | GenericResult::LazySeq(_)
        | GenericResult::LazyObject(_)
        | GenericResult::None
        | GenericResult::Error(_)
        | GenericResult::Break(_)
        | GenericResult::Halt(_) => false,
    }
}

/// Parameters for [`render_eval_all_results`], shared by the initial render and the `-i`
/// `--unwrapScalar=false` fallback (#8520).
struct EvalAllRender<'a> {
    /// Each result's document and file, where the evaluation handed them over (#2427): yq's
    /// printer separates the results by them.
    origins: Option<&'a [jq::ResultOrigin]>,
    merged_tree: Option<&'a CommentTree>,
    rename_trees: Option<&'a [Option<CommentTree>]>,
    /// The presentation the results' handles name, and the sources they name it in (ADR-0030 P2,
    /// #5429).
    presented: Option<(&'a ea_presentation::EaPresentation, &'a [GatheredSource])>,
    output_config: &'a OutputConfig,
    has_split_doc: bool,
    several_documents: bool,
    strip_style: bool,
}

/// Outcome of [`render_eval_all_results`].
struct EvalAllRenderOutcome {
    any_truthy: bool,
    emitted_string: bool,
}

/// `--eval-all`'s one evaluation of every document, and each result's document and file when
/// `origins` asks for them (#2427).
fn eval_documents_together_noting_origins<'a>(
    expr: &Expr,
    documents: &[(OwnedValue, usize, usize, bool)],
    origins: bool,
    presentation: Option<&mut ea_presentation::EaPresentation>,
    alias_tables: EaAliasTables,
) -> (QueryResult<'a, Vec<u64>>, Option<Vec<jq::ResultOrigin>>) {
    let _ea_aliases =
        (!alias_tables.is_empty()).then(|| alias_identity::enter_eval_all_tables(alias_tables));
    // ADR-0030 P2 (#5429): under the presentation gate the reindexed documents are kept, since
    // the handles the results carry name their nodes.
    if let Some(presentation) = presentation {
        let mut nodes = Vec::new();
        let (result, origins, kept) = jq::eval_documents_together_presenting::<Vec<u64>, YqSemantics>(
            expr,
            documents,
            origins,
            Some(&mut nodes),
        );
        presentation.keep(kept, nodes);
        return (result, origins);
    }
    if origins {
        let (result, origins) =
            jq::eval_documents_together_with_origins::<Vec<u64>, YqSemantics>(expr, documents);
        (result, Some(origins))
    } else {
        (
            jq::eval_documents_together::<Vec<u64>, YqSemantics>(expr, documents),
            None,
        )
    }
}

/// The origin of a result yq builds with no document (#7019).
const FRESH_RESULT: jq::ResultOrigin = jq::ResultOrigin {
    document: 0,
    file: 0,
    detached: true,
};

/// Write each `--eval-all` result to the file `split_expr` names (#9399), returning whether any
/// was truthy.
fn split_eval_all_results(
    results: &[OwnedValue],
    render: &EvalAllRender<'_>,
    split_expr: &Expr,
    mut files: SplitFiles,
    no_document: bool,
    sink: &mut ErrorSink,
) -> Result<bool> {
    let mut any_truthy = false;
    // A halt the filter raised leaves the results before it, which are written; one a name
    // expression raises ends the run (#791).
    let halted_before = sink.halted().is_some();
    for (i, (result, output_index)) in results.iter().zip(0_i64..).enumerate() {
        any_truthy |= !jq::yq_owned_no_match(result);
        let (value, tree) = eval_all_result_tree(i, result, results.len(), render);
        let origin = match render.origins {
            Some(origins) => Some(origins[i]),
            None => no_document.then_some(FRESH_RESULT),
        };
        let node = render
            .presented
            .filter(|_| !origin.is_some_and(|o| o.detached))
            .and_then(|(p, s)| p.split_cursor(i, results.len(), s))
            .unwrap_or_default();
        write_split_result(
            &value,
            &tree,
            split_expr,
            SplitPosition {
                output_index,
                origin,
                first_in_doc: i == 0 || render.has_split_doc || render.several_documents,
                node,
            },
            render.output_config,
            &mut files,
            sink,
        )?;
        if files.run_ended || (!halted_before && sink.halted().is_some()) {
            break;
        }
    }
    Ok(any_truthy)
}

/// `--eval-all`'s result number `i` as it is printed: the value, and the comments, style and anchors
/// it keeps.
fn eval_all_result_tree<'a>(
    i: usize,
    result: &'a OwnedValue,
    total: usize,
    render: &EvalAllRender<'a>,
) -> (
    std::borrow::Cow<'a, OwnedValue>,
    std::borrow::Cow<'a, CommentTree>,
) {
    let renamed = render.rename_trees.and_then(|trees| trees.get(i)?.as_ref());
    if let Some(tree) = render.merged_tree.or(renamed) {
        return (
            std::borrow::Cow::Borrowed(result),
            std::borrow::Cow::Borrowed(tree),
        );
    }
    let from_node = render
        .presented
        .and_then(|(presented, sources)| presented.result_tree(i, result, total, sources));
    let (tree, result_node_root) = match from_node {
        Some((tree, is_root)) => (Some(tree), Some(is_root)),
        None => (
            render
                .presented
                .and_then(|(presented, sources)| presented.tree_of(result, sources)),
            None,
        ),
    };
    let (value, mut tree) = if let Some(mut tree) = tree {
        if !holds_alias_mark(&tree) && !holds_merge_record(&tree) {
            (std::borrow::Cow::Borrowed(result), tree)
        } else {
            let mut value = result.clone();
            enforce_anchor_soundness_printed(
                &mut value,
                &mut tree,
                render.output_config.sort_keys,
                None,
            );
            (std::borrow::Cow::Owned(value), tree)
        }
    } else {
        (std::borrow::Cow::Borrowed(result), CommentTree::empty())
    };
    if let Some(is_root) =
        result_node_root.filter(|_| !WRAP_SCALARS.load(std::sync::atomic::Ordering::SeqCst))
    {
        unwrap_bare_scalar_tree(&value, &mut tree, is_root);
    }
    if jq::tostring_style::carried_by(&value) {
        apply_tostring_styles(&value, None, &mut tree);
    }
    if render.strip_style {
        defer_held_line_comments(&value, &mut tree, true);
        tree = strip_presentation_style(&value, &tree);
    }
    (value, std::borrow::Cow::Owned(tree))
}

/// Render `--eval-all` results into `writer`, returning whether any result was truthy and whether
/// any top-level result was a string (#8520).
fn render_eval_all_results<W: Write>(
    writer: &mut W,
    results: &[OwnedValue],
    render: &EvalAllRender<'_>,
) -> Result<EvalAllRenderOutcome> {
    let mut split_doc_state = SplitDocState::new(render.has_split_doc);
    let mut any_truthy = false;
    let mut emitted_string = false;
    let yaml_documents = !render.has_split_doc
        && render.output_config.output_format == OutputFormat::Yaml
        && !render.output_config.no_doc;
    let origins = render.origins.filter(|_| yaml_documents);
    let printed_origins = PrintedOrigins::default();
    for (i, result) in results.iter().enumerate() {
        let (value, tree) = eval_all_result_tree(i, result, results.len(), render);
        let own_marker = prints_own_marker(&value, &tree);
        let origin = origins.map(|origins| origins[i]);
        let wants_doc_separator = match origin {
            Some(origin) => printed_origins.separates(origin),
            None => yaml_documents && render.several_documents,
        };
        let mut doc_streamed = i > 0;
        let separator = if render.has_split_doc {
            // The filter explicitly marks its outputs as separate
            // documents (`split_doc`); route through the same state
            // machine every other output path uses for that, or no
            // separator is ever written here at all. Deferred into
            // `output_value` under `-0`, same as every other arm here.
            split_doc_state.write_separator(writer, render.output_config, own_marker)?
        } else if wants_doc_separator && i > 0 && !render.output_config.nul_output && !own_marker {
            // `---` BETWEEN results (not before the first) -- deliberately
            // different from --slurp's no-separator convention, since
            // eval-all is explicitly a multi-document-stream feature (#715).
            //
            // Skipped under `-0` (#1709 code review): a NUL-checked
            // result can still fail `output_value`'s own check, and
            // writing this eagerly would leave a stray `---` for a
            // document whose own content never made it out -- same bug
            // class the M2 streaming path's `PendingSeparator` exists
            // to close. `output_value` writes it lazily instead, below,
            // once its own check has passed.
            writeln!(writer, "---")?;
            None
        } else {
            (wants_doc_separator && render.output_config.nul_output).then_some(DocSeparatorArgs {
                doc_streamed: &mut doc_streamed,
                no_doc: render.output_config.no_doc,
                own_marker,
            })
        };
        any_truthy |= !jq::yq_owned_no_match(result);
        emitted_string |= matches!(result, OwnedValue::String(_));
        output_value(writer, &value, &tree, render.output_config, separator)?;
        if let Some(origin) = origin {
            printed_origins.printed(origin);
        }
    }
    Ok(EvalAllRenderOutcome {
        any_truthy,
        emitted_string,
    })
}

/// Parameters for [`render_inplace_doc_results`], shared by the initial DOM render and the `-i`
/// `--unwrapScalar=false` fallback (#8520).
struct InplaceDocRender<'a> {
    is_multi_doc: bool,
    has_split_doc: bool,
    has_front_matter_body: bool,
    output_config: &'a OutputConfig,
    args_output_format_is_yaml: bool,
}

/// Outcome of [`render_inplace_doc_results`].
struct InplaceRenderOutcome {
    buffer: Vec<u8>,
    any_real_output: bool,
    any_truthy: bool,
    emitted_string: bool,
}

/// Render evaluated `--inplace` documents into a byte buffer (#1349, #8520).
fn render_inplace_doc_results(
    doc_results: &[Vec<ResultWithComments>],
    render: &InplaceDocRender<'_>,
) -> Result<InplaceRenderOutcome> {
    let mut buffer = Vec::new();
    let mut any_real_output = false;
    let mut any_truthy = false;
    let mut emitted_string = false;
    {
        let mut buf_writer = BufWriter::new(&mut buffer);
        let mut split_doc_state = SplitDocState::new(render.has_split_doc);
        // Tracks "has any *earlier* document in this file already had real output" (#1497).
        let mut any_doc_output_this_file = false;
        for results in doc_results {
            let mut doc_had_output = false;
            for (result, comments) in results {
                let wants_doc_separator = !doc_had_output
                    && !render.has_split_doc
                    && render.output_config.output_format == OutputFormat::Yaml
                    && !render.output_config.no_doc
                    && render.is_multi_doc
                    && !render.has_front_matter_body
                    && any_doc_output_this_file;
                let defer_to_nul_check = wants_doc_separator && render.output_config.nul_output;
                let own_marker = prints_own_marker(result, comments);
                if wants_doc_separator && !render.output_config.nul_output && !own_marker {
                    writeln!(buf_writer, "---")?;
                }
                if !defer_to_nul_check {
                    doc_had_output = true;
                    any_doc_output_this_file = true;
                }
                let split_separator = split_doc_state.write_separator(
                    &mut buf_writer,
                    render.output_config,
                    own_marker,
                )?;
                any_truthy |= !jq::yq_result_no_match(
                    result,
                    comments.meta(),
                    render.args_output_format_is_yaml,
                );
                emitted_string |= matches!(result, OwnedValue::String(_));
                let separator = split_separator.or_else(|| {
                    defer_to_nul_check.then_some(DocSeparatorArgs {
                        doc_streamed: &mut any_doc_output_this_file,
                        no_doc: render.output_config.no_doc,
                        own_marker,
                    })
                });
                output_value(
                    &mut buf_writer,
                    result,
                    comments,
                    render.output_config,
                    separator,
                )?;
                if defer_to_nul_check {
                    doc_had_output = true;
                }
                any_real_output = true;
            }
        }
        buf_writer.flush()?;
    }
    Ok(InplaceRenderOutcome {
        buffer,
        any_real_output,
        any_truthy,
        emitted_string,
    })
}

/// Replace the contents of an `-i` file.
fn write_in_place(path: &Path, bytes: &[u8]) -> Result<()> {
    std::fs::write(path, bytes)
        .with_context(|| format!("failed to write to file: {}", path.display()))
}

#[cfg(test)]
mod tests;
