//! Printing a value and its presentation tree as YAML.

use super::*;

/// Whether `value`/`comments` should render in YAML flow style (`[...]`/
/// `{...}`, issue #739) -- `comments.style() == "flow"`.
///
/// An element's own line comment no longer demotes the collection to block
/// style: a `#` comment runs to the end of the line, so [`render_flow`] breaks
/// the line after it the way go-yaml does (#2708).
pub(super) fn is_flow_safe(_value: &OwnedValue, comments: &CommentTree) -> bool {
    comments.style() == "flow"
}

/// Whether this node's content is deferred to its own indented block below
/// the `key:`/`-` that introduces it, rather than sharing that line.
///
/// The single definition of a test the block-mapping and block-sequence arms
/// of [`emit_yaml_value_at_depth`] each used to spell inline — extracted
/// because #763 adds a third reason to stay on one line: an aliased node
/// renders as `*name`, so it is inline no matter how large the anchored
/// value it points at happens to be. Getting that wrong renders `b: *x` as
/// a block mapping with `*x` dangling above it.
/// The indent for a block child under a field's value: `indent` rounded up to
/// the next multiple of the output's indent width, as go-yaml's emitter does
/// (#1485, #1881). The DOM twin of `light.rs`'s `compact_child_indent`, and
/// the very same [`deeper_yaml_indent`] so the two writers cannot drift --
/// both are pinned against the same oracle behaviour (#763).
///
/// `config.indent_str` is `-I` copies of the indent character (`\t` alone
/// under `--tab`). Outside a compact block-sequence chain `indent`'s width is
/// already a multiple of it, and this is the ordinary `{indent}{indent_str}`
/// step.
fn compact_child_indent(indent: &str, indent_str: &str) -> String {
    let width = indent_str.chars().count();
    let unit = indent_str.chars().next().unwrap_or(' ');
    deeper_yaml_indent(indent, width, unit)
}

pub(super) fn defers_to_own_block(value: &OwnedValue, comments: &CommentTree) -> bool {
    comments.alias_name().is_none()
        && !is_flow_safe(value, comments)
        && (matches!(value, OwnedValue::Object(o) if !o.is_empty() || comments.meta().has_validated_merge())
            || matches!(value, OwnedValue::Array(a) if !a.is_empty()))
}

/// `quoted_key` (a key as [`yaml_quote_key`] wrote it) behind mapping key
/// `key`'s own `&name ` anchor declaration and explicit tag, if it has them
/// (#2598, #4088). The key-side twin of [`anchor_decl_prefix`], matching
/// `write_yaml_field_key` in `light.rs`: `&k !Foo key: &v 1`. Allocates only for
/// an anchored, tagged or alias key.
///
/// A key that is an alias is `*name` instead (#5469), with the space yq writes before a block
/// mapping's `:` (`*a : 1`) and none in a flow mapping (`{*a: 1}`).
fn with_key_anchor(comments: &CommentTree, key: &str, quoted_key: String, flow: bool) -> String {
    if let Some(name) = comments.key_alias(key) {
        return if flow {
            format!("*{name}")
        } else {
            format!("*{name} ")
        };
    }
    match (comments.key_anchor(key), comments.key_tag(key)) {
        (Some(name), Some(tag)) => format!("&{name} {tag} {quoted_key}"),
        (Some(name), None) => format!("&{name} {quoted_key}"),
        // #4088: the key's explicit tag, as the streaming writer's
        // `write_yaml_field_key` does.
        (None, Some(tag)) => format!("{tag} {quoted_key}"),
        (None, None) => quoted_key,
    }
}

/// This node's `&name` anchor declaration as ` &name` (leading space), or
/// `""` if it declares none (#763).
///
/// The leading space is part of the returned string because every call site
/// appends it directly after a `:` or `-`, exactly as `write_deferred_value`
/// in `light.rs` does for the streaming writer.
fn anchor_decl_prefix(comments: &CommentTree) -> String {
    comments
        .declared_anchor()
        .map_or_else(String::new, |name| format!(" &{name}"))
}

/// Format a node's own trailing comment (issue #710) as `" # text"`, or
/// `""` if it has none — the single point of change for the separator
/// convention shared by every `emit_yaml_value` call site that appends one
/// *on the same line* as the rest of the value (safe only when that value
/// renders as a single line — a scalar, or an empty/flow-style container).
///
/// A multi-line comment (one `line_comment = "m\nl"` write can store one,
/// #798 — see [`meta_comment_text`] for the stored shape) puts its first
/// line there and every further line on its own line at `indent`, the
/// indent of the line the value sits on (its key's, or its `- `'s). One
/// real-yq quirk on top, live-verified against pinned v4.53.3: at the top
/// level (`indent` empty) go-yaml inserts a blank line before the
/// continuation (`a: 1 # m` / blank / `# l`), and nowhere else (`  b: 1 #
/// m` / `  # l`). An empty stored line stays empty rather than indented.
pub(super) fn trailing_comment_suffix(comments: &CommentTree, indent: &str) -> String {
    comments
        .own()
        .map_or_else(String::new, |comment| comment_suffix_text(comment, indent))
}

/// [`trailing_comment_suffix`] for a comment string rather than a node's own: the first line
/// after a space, every further line on its own line at `indent`. Also renders a *key's*
/// comment, which can hold two (a comment floated onto it, then its own; #2806).
pub(super) fn comment_suffix_text(comment: &str, indent: &str) -> String {
    let mut lines = comment.split('\n');
    let mut out = format!(" {}", lines.next().unwrap_or_default());
    for (i, line) in lines.enumerate() {
        if i == 0 && indent.is_empty() {
            out.push('\n');
        }
        out.push('\n');
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
    }
    out
}

/// Append a container's own trailing comment (#710/#793) as a standalone
/// comment line at `indent`, rather than concatenating it onto `body`'s
/// last line the way [`trailing_comment_suffix`] does. `body` here is
/// always genuinely multi-line block content (a non-empty, block-rendered
/// `Array`/`Object`) — gluing the container's *own* comment onto that last
/// line would make it indistinguishable from the last child's own trailing
/// comment on that same line, silently merging two distinct comments into
/// one (#793). `OwnedValue` carries no source flow/block style, so this
/// doesn't attempt to match real `yq`'s exact output (which keeps flow
/// style, staying on one line); it only guarantees the two comments never
/// collide.
pub(super) fn append_own_comment_line(
    body: String,
    own_comment: Option<&str>,
    indent: &str,
) -> String {
    match own_comment {
        // Line by line, for the multi-line shape a `line_comment =` write
        // can store (#798): each stored line is already a complete comment
        // line (or empty), so it only needs the indent.
        Some(c) => c.split('\n').fold(body, |mut acc, line| {
            acc.push('\n');
            if !line.is_empty() {
                acc.push_str(indent);
                acc.push_str(line);
            }
            acc
        }),
        None => body,
    }
}

/// Prepend a node's standalone head comment lines (#798 PR2, #2795 PR B) at
/// `indent`, one per source line, before `body` — the DOM twin of
/// `write_head_comments_at`/`write_head_comment_lines` in `light.rs`'s
/// streaming route. `head` is already raw (`#` and all); an empty entry is a
/// blank line *within* the head block and is written bare (no indent),
/// matching [`append_own_comment_line`]'s same per-line convention and the
/// streaming route's own reproduction of an interior blank line.
pub(super) fn prepend_head_comment_lines(body: String, head: &[String], indent: &str) -> String {
    if head.is_empty() {
        return body;
    }
    let mut out = String::with_capacity(body.len());
    for line in head {
        if !line.is_empty() {
            out.push_str(indent);
            out.push_str(line);
        }
        out.push('\n');
    }
    out.push_str(&body);
    out
}

/// `foot` without the single trailing empty entry that records a blank line after the block for
/// `foot_comment` (#5053), which is not printed.
fn without_trailing_blank(foot: &[String]) -> &[String] {
    foot.strip_suffix(&[String::new()][..]).unwrap_or(foot)
}

/// Append a node's standalone foot comment lines (#798 PR2, #2795 PR B) at
/// `indent`, one per source line, after `body` — the DOM twin of
/// `write_foot_comments_at`/`write_foot_comment_lines` in `light.rs`'s
/// streaming route. Returns whether anything was appended, so a caller can
/// reproduce that route's rule of a blank line between a foot and a
/// following sibling in the same collection.
pub(super) fn append_foot_comment_lines(
    body: String,
    foot: &[String],
    indent: &str,
) -> (String, bool) {
    // The caller writes the blank line before a following sibling, and EOF / `---` take none.
    let foot = without_trailing_blank(foot);
    let out = foot.iter().fold(body, |mut acc, line| {
        acc.push('\n');
        if !line.is_empty() {
            acc.push_str(indent);
            acc.push_str(line);
        }
        acc
    });
    (out, !foot.is_empty())
}

struct MappingEntryCommentFlags {
    defers_block: bool,
    is_last: bool,
    embedded_value_head: bool,
    next_has_head: bool,
}

/// Append a block mapping entry's carried block-foot, `value_foot`, key `foot_comment`, and
/// non-embedded `value_head` in go-yaml's order (#8783, #9045).
#[cold]
#[inline(never)]
fn append_mapping_entry_comments(
    rendered: String,
    meta: &NodeMeta,
    carried_foot: &[String],
    flags: MappingEntryCommentFlags,
    indent: &str,
) -> (String, bool) {
    let append_block = |base: String, had: bool, lines: &[String], at_end: bool| {
        if lines.is_empty() {
            (base, had)
        } else {
            let base = if had || at_end { base + "\n" } else { base };
            // A foot held until the document ends is written at column 0 (#2796).
            append_foot_comment_lines(base, lines, if at_end { "" } else { indent })
        }
    };
    let (rendered, had_foot) = if flags.defers_block {
        let (rendered, had_key) = append_block(rendered, false, meta.foot_comment(), false);
        if flags.is_last {
            append_block(rendered, had_key, meta.value_foot(), true)
        } else {
            (rendered, had_key)
        }
    } else {
        let (rendered, had) = append_block(rendered, false, carried_foot, false);
        let (rendered, had) = append_block(rendered, had, meta.value_foot(), false);
        append_block(rendered, had, meta.foot_comment(), false)
    };
    let value_head = meta.value_head();
    if !value_head.is_empty() && !flags.embedded_value_head && !flags.next_has_head {
        let mut out = rendered;
        if had_foot {
            out.push('\n');
        }
        for line in value_head {
            out.push('\n');
            if !line.is_empty() {
                out.push_str(indent);
                out.push_str(line);
            }
        }
        (out, false)
    } else {
        (rendered, had_foot)
    }
}

/// Join block-mapping/-sequence entries with `"\n"`, inserting one extra
/// blank line before an entry whose predecessor ended in a foot comment
/// (#2795 PR B) — the DOM twin of `stream_yaml_value`'s `prev_had_foot`
/// handling in `light.rs` for the same rule.
fn join_block_entries(entries: Vec<(String, bool)>) -> String {
    let mut out = String::new();
    for (i, (entry, _)) in entries.iter().enumerate() {
        if i > 0 {
            if entries[i - 1].1 {
                out.push('\n');
            }
            out.push('\n');
        }
        out.push_str(entry);
    }
    out
}

/// An object's entries for the YAML writer: in document order (a repeated key once per entry), each
/// flagged live or shadow, optionally sorted by key.
///
/// An object with no repeated key and no sort is walked in place, one entry at a time, as the writer
/// always did; only the other cases collect. Kept as one small enum so the iterator's state stays
/// out of `emit_yaml_value_at_depth`'s frame, which the nesting-depth guard is sized against (#1017).
pub(super) enum ObjectEntries<'a> {
    Plain(
        succinctly::jq::field_map::Iter<'a, OwnedValue>,
        Option<&'a KeyNotes>,
    ),
    Listed(std::vec::IntoIter<ObjectEntry<'a>>),
}

/// One entry of a mapping: its key, its value, whether it wears the record the tree keeps for the
/// live (last) entry of its key, and, for a shadow, its position among that key's earlier entries
/// (0 for the first), which is how [`field_comments_of`] finds the spelling the tree kept for it
/// (#6335). Last, what the mapping notes of its key, where that is more than its text (#6547).
pub(super) type ObjectEntry<'a> = (&'a str, &'a OwnedValue, bool, usize, Option<&'a KeyNote>);

/// Counts the entries seen per key: the one definition of "the n-th earlier entry of this key"
/// that the writer ([`ObjectEntries`]) and the `to_entries` trace
/// (`reshape_presentation.rs`) share, and that the by-key tree's shadow leaves are numbered by
/// (#6335).
#[derive(Default)]
pub(super) struct KeyCounts<'a>(pub(super) std::collections::HashMap<&'a str, usize>);

impl<'a> KeyCounts<'a> {
    /// How many entries of `key` were counted before this one; counts this one.
    pub(super) fn bump(&mut self, key: &'a str) -> usize {
        let count = self.0.entry(key).or_insert(0);
        let before = *count;
        *count += 1;
        before
    }

    /// How many entries of `key` have been counted.
    pub(super) fn of(&self, key: &str) -> usize {
        self.0.get(key).copied().unwrap_or(0)
    }
}

impl<'a> ObjectEntries<'a> {
    pub(super) fn of(obj: &'a ObjectMap, comments: &CommentTree, sort_keys: bool) -> Self {
        if !sort_keys && !obj.has_shadows() {
            return Self::Plain(obj.iter(), obj.key_notes());
        }
        Self::Listed(Self::listed(obj, comments, sort_keys).into_iter())
    }

    #[inline(never)]
    pub(super) fn listed(
        obj: &'a ObjectMap,
        comments: &CommentTree,
        sort_keys: bool,
    ) -> Vec<ObjectEntry<'a>> {
        let mut entries: Vec<_> = obj
            .occurrences()
            .flagged()
            .map(|(k, v, live)| (k, v, live, 0, None))
            .collect();
        // Only a tree that kept a shadow leaf (its spelling, comment, tag or quoting) has anything
        // to find by ordinal; the rest print plain, so no entry is numbered.
        if comments.has_shadow_leaves() {
            // Document order, so the count of a key's earlier shadows is the ordinal of this one.
            let mut totals = KeyCounts::default();
            for (k, _, live, ..) in &entries {
                if !live {
                    totals.bump(k);
                }
            }
            let mut seen = KeyCounts::default();
            for (k, _, live, ordinal, _) in &mut entries {
                if !*live {
                    let position = seen.bump(k);
                    // A tree that kept a different number of shadows for this key than the
                    // mapping now holds (a write changed the count) cannot be aligned by
                    // position: the entry prints plain rather than another one's spelling.
                    let kept = comments.key_meta(k).map_or(0, KeyMeta::shadow_count);
                    *ordinal = if kept == totals.of(k) {
                        position
                    } else {
                        usize::MAX
                    };
                }
            }
        }
        let notes = obj.occurrence_notes();
        for (entry, note) in entries.iter_mut().zip(&notes) {
            entry.4 = written_note(entry.0, *note);
        }
        if obj.has_shadows() && !notes.is_empty() {
            records_by_key_type(&mut entries, &notes, comments);
        }
        // Sorting is stable, so a key's entries keep their document order.
        if sort_keys {
            crate::util::sort::sort_slice_by(&mut entries, |a, b| a.0.cmp(b.0));
        }
        entries
    }
}

impl<'a> Iterator for ObjectEntries<'a> {
    type Item = ObjectEntry<'a>;

    #[inline]
    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Self::Plain(iter, notes) => iter.next().map(|(k, v)| {
                let note = notes.and_then(|notes| notes.live(k));
                (k, v, true, 0, written_note(k, note))
            }),
            Self::Listed(iter) => iter.next(),
        }
    }
}

/// Give each of the entries that share a key's text the tree record that is of its own type, where
/// a filter put them together (#6547). The tree finds a record by the text, so `.m += {"1": 9}`
/// over `1: a # c` left the integer key's comment on the new string entry.
#[cold]
#[inline(never)]
fn records_by_key_type<'a>(
    entries: &mut [ObjectEntry<'a>],
    notes: &[Option<&'a KeyNote>],
    comments: &CommentTree,
) {
    let mut by_text: std::collections::HashMap<&str, Vec<usize>> = std::collections::HashMap::new();
    for (at, (key, ..)) in entries.iter().enumerate() {
        by_text.entry(*key).or_default().push(at);
    }
    for (key, places) in by_text.into_iter().filter(|(_, places)| places.len() > 1) {
        let live = places[places.len() - 1];
        let held: Vec<_> = places.iter().map(|at| notes[*at]).collect();
        // The types differ, so a string is one whatever its text.
        if held.iter().any(|note| *note != held[0]) {
            for &at in &places {
                entries[at].4 = notes[at];
            }
        }
        let wearer = record_wearer(comments, key, &held).map(|nth| places[nth]);
        if wearer != Some(live) {
            (entries[live].2, entries[live].3) = (false, usize::MAX);
            if let Some(at) = wearer {
                (entries[at].2, entries[at].3) = (true, 0);
            }
        }
    }
}

/// Which entry of `key`, whose entries have `notes` in document order, the record is of that `tree`
/// keeps for the live one (#6547). That is the last entry, unless a write added it beside the entry
/// the record describes. `None` where the record could be of either.
pub(super) fn record_wearer(
    tree: &CommentTree,
    key: &str,
    notes: &[Option<&KeyNote>],
) -> Option<usize> {
    let live = notes.len().checked_sub(1)?;
    let kept = tree.key_meta(key).map_or(0, KeyMeta::shadow_count);
    if kept == live || notes.iter().all(Option::is_none) {
        return Some(live);
    }
    // The mark of an alias whose anchor is not printed is gone, and its key looks like a plain one.
    let was_alias = |note: Option<&KeyNote>| {
        note == Some(&KeyNote::Alias) && is_record_of(tree, key, Some(&KeyNote::Plain))
    };
    if is_record_of(tree, key, notes[live]) {
        let unsure = notes[..live].iter().copied().any(was_alias);
        return (!unsure).then_some(live);
    }
    let fits = |note: Option<&KeyNote>| note.is_some() && is_record_of(tree, key, note);
    let earlier = notes[..live].iter().copied();
    let found = earlier.clone().position(fits);
    found
        .or_else(|| earlier.clone().position(was_alias))
        .or(Some(live))
}

/// Whether the record `tree` keeps for `key` can be that of a key with `note`.
fn is_record_of(tree: &CommentTree, key: &str, note: Option<&KeyNote>) -> bool {
    let record = tree.key_meta(key);
    let quoted = record.is_some_and(|meta| meta.is_quoted() || meta.is_block());
    let tag = tree.key_tag(key);
    let alias = tree.key_alias(key).is_some();
    match note {
        // The text says what the key is, which is not so of an alias or a tagged key.
        None => !alias && tag.is_none_or(|tag| tag == "!!str"),
        Some(KeyNote::Str) => quoted || tag == Some("!!str"),
        // The string or the typed key of that text (#2802).
        Some(KeyNote::Text) => !alias && tag.is_none_or(|tag| tag == "!!str"),
        Some(KeyNote::Plain) => !quoted && tag.is_none() && !alias,
        Some(KeyNote::Tagged(_)) => tag.is_some_and(|tag| tag != "!!str"),
        Some(KeyNote::Alias) => alias,
        Some(KeyNote::Merge) => tree.key_style(key) == KEY_STYLE_PLAIN_MERGE,
        Some(KeyNote::Collection(_)) => !alias,
    }
}

/// The tree key-level presentation (quoting, an anchor, a tag, a comment on the key) is read from.
/// It is keyed by key like [`field_comments_of`]'s, so an earlier entry of a repeated key gets none
/// of its sibling's: an anchor declared on the live key is not declared twice. It reads the record
/// kept for it by its `ordinal` among the key's earlier entries (#9254).
pub(super) fn key_comments_of<'a>(
    comments: &'a CommentTree,
    key: &str,
    live: bool,
    ordinal: usize,
) -> &'a CommentTree {
    if live {
        comments
    } else {
        comments.shadow_key(key, ordinal)
    }
}

/// The presentation subtree for an object entry. The tree is keyed by key, so it describes the
/// live (last) entry of a repeated key; an earlier entry of that key (a shadow, ADR-0027) never
/// wears its sibling's comments, anchor and style. It gets the leaf the key kept for it, found
/// by its `ordinal` among the key's earlier entries: how its value was spelled (`a:` as an empty
/// value, `~`, `True`, #6335) and its own comment, tag and quoting (#5429), and the same of
/// what sits below the value (#9190), and its anchors and aliases (#5426). A key with no tree for it prints it plain.
fn field_comments_of<'a>(
    comments: &'a CommentTree,
    key: &str,
    live: bool,
    ordinal: usize,
) -> &'a CommentTree {
    if live {
        comments.field(key)
    } else {
        comments.shadow_field(key, ordinal)
    }
}

/// Emit a YAML value as a string, appending each node's trailing same-line
/// comment from the parallel `comments` tree (issue #710). Flow-style
/// (`in_flow`) contexts never append one — flow items are comma-joined on
/// one line, so there's no meaningful "trailing" position between them.
///
/// `indent` is the exact indent *string* to prepend to this value's own
/// top-level line(s) — not a `depth: usize` repetition count. A block
/// sequence item whose value is a non-empty mapping/sequence renders in
/// real yq's "compact" form (`- ` shares its line with the value's first
/// field/element, and the rest of the value's own content aligns under
/// that first line's content rather than under a full `config.indent_str`
/// step further — see the `Array` arm below), so a plain `depth *
/// config.indent_str` formula can't express every line's indent; passing
/// the literal string lets a compact caller hand down `indent` plus a
/// fixed 2-character offset instead of a whole extra `config.indent_str`
/// step (#785).
pub(super) fn emit_yaml_value(
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    indent: &str,
    in_flow: bool,
) -> String {
    emit_yaml_value_at_depth(value, comments, config, indent, in_flow, 0, indent)
}

/// Panics past `succinctly::jq::MAX_VALUE_TREE_DEPTH` levels of nesting
/// (#1017) -- see [`reconcile_presentation_at_depth`], the sibling this
/// mirrors: both are the default YAML-target output emitters for a
/// filter's evaluated result (JSON-target has `output::format_json_impl`,
/// guarded by #1015; this is YAML-target's own copy), reachable on a
/// value constructed via `reduce`/`foreach`/etc. with no adversarial
/// document on either side.
///
/// `owner_indent` (#1485, was `recursion_base`): the indent of the *container this value belongs
/// to*, which a flow collection with comments closes at (`render_flow`'s
/// `owner`) -- equal to `indent` everywhere except right after a real-yq
/// "compact" positioning (the `Array` arm's two compact branches below, which
/// pass this call's own pre-compact `indent` rather than the compact-adjusted
/// one they pass as `indent` itself). It no longer steers how deep a block
/// child nests: that is `compact_child_indent`'s round-up from the field's own
/// column (#1881).
pub(super) fn emit_yaml_value_at_depth(
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    indent: &str,
    in_flow: bool,
    depth: usize,
    owner_indent: &str,
) -> String {
    assert_value_tree_depth(depth);
    // An alias renders as `*name` and never writes the value it resolves
    // to — the DOM twin of `stream_yaml_value`'s own `YamlValue::Alias`
    // arm in `light.rs` (#763). This has to come before the value dispatch
    // below, not inside it: `to_owned` already cloned the *target's* value
    // into this position, so by here an alias is indistinguishable from a
    // plain copy by shape alone. Emitted structurally rather than as a
    // string, since `yaml_quote_string` quotes anything starting with `*`.
    //
    // `enforce_anchor_soundness` has already cleared any mark that could
    // not be resolved from this document, so reaching here guarantees a
    // matching `&name` is emitted earlier in the output.
    if let Some(name) = comments.alias_name() {
        return format!("*{name}");
    }
    if comments.style() == "tagged"
        || comments.meta().tag().is_some()
        || comments.meta().spelling().is_some()
    {
        if let Some(tagged) = emit_tagged_scalar(
            value,
            comments,
            config,
            indent,
            in_flow,
            depth,
            owner_indent,
        ) {
            return tagged;
        }
    }
    match value {
        // ADR-0028: the document's own spelling (`~`, `Null`, nothing at all). Nothing at all
        // cannot be an item of a flow collection, where it would drop the item on reading back.
        OwnedValue::SpelledScalar(_, text) if text.is_empty() && in_flow => "null".to_string(),
        // #6292: a word only a `!!bool` made a boolean reads back as a string without the tag.
        OwnedValue::SpelledScalar(kind, text)
            if depth > 0
                && kind
                    .as_bool()
                    .is_some_and(|b| succinctly::yaml::bool_text_needs_tag(text, b)) =>
        {
            format!("!!bool {text}")
        }
        OwnedValue::SpelledScalar(_, text) => text.to_string(),
        OwnedValue::Null => "null".to_string(),
        OwnedValue::Bool(b) => b.to_string(),
        OwnedValue::Int(n) => n.to_string(),
        // #1071: a computed non-finite is Go's `NaN`/`+Inf`/`-Inf`, which reads back as a
        // string, so anywhere nested it carries the `!!float` tag a whole float does.
        OwnedValue::Float(f) if f.is_nan() || f.is_infinite() => {
            let text = nonfinite_display_string::<YqSemantics>(*f);
            if depth == 0 {
                text.to_string()
            } else {
                format!("!!float {text}")
            }
        }
        // Real yq drops a computed whole float's decimal point (`2`, not
        // `2.0`) only at document-root scalar position, where it suppresses
        // every tag (issue #949; `echo '!!str 5' | yq '.'` prints a bare
        // `5` too). Anywhere nested -- an object field, an array element,
        // an `-i` in-place edit -- it keeps the same shortest spelling but
        // precedes it with an explicit `!!float` tag whenever that spelling
        // would read back as an int (`a: !!float 2`, issue #1090).
        OwnedValue::Float(f) if depth == 0 => format_float_yq_yaml(*f),
        OwnedValue::Float(f) => format_float_yq_yaml_nested(*f),
        OwnedValue::NumberLiteral(NumberRepr::Float(f), literal)
            if f.is_nan() || f.is_infinite() =>
        {
            nonfinite_literal_display(*f, literal).to_string()
        }
        // #3576: yq's JSON decoder keeps no spelling for a float it reads, so a
        // JSON-sourced run prints the float the way a computed one is (`1e+20`).
        OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if config.json_sourced_floats => {
            output::json_sourced_float_display(*f)
        }
        // #3027: the `0x-10` yq's arithmetic writes for a negative hex or octal result reads back
        // as a string, so anywhere nested it carries the `!!int` tag, as a whole float's `!!float`.
        OwnedValue::NumberLiteral(NumberRepr::Int(_), literal)
            if depth > 0 && int_literal_reads_back_as_string(literal) =>
        {
            tagged_int_literal(literal)
        }
        // #6958: an underscored float echoes its text, which alone reads as an integer or as no
        // number, so anywhere nested it carries the `!!float` tag, as yq's encoder writes it.
        OwnedValue::NumberLiteral(NumberRepr::Float(_), literal)
            if depth > 0
                && succinctly::yaml::is_underscored_float(literal)
                && succinctly::yaml::needs_explicit_float_tag_in_yaml(literal) =>
        {
            format!("!!float {literal}")
        }
        OwnedValue::NumberLiteral(_, literal) => {
            // Echo the source spelling verbatim (#1008) rather than
            // routing through `number_str()`/`format_number_jq_compat`,
            // which reformats per jq's own rules (uppercase `E`, forced
            // sign) -- this file is yq-CLI-only, no jq caller to protect,
            // and yq preserves a document literal's exact text.
            literal.to_string()
        }
        OwnedValue::String(s) => {
            let style = known_string_style(value, comments.style());
            emit_string_scalar(s, style, in_flow, config, indent, owner_indent)
        }
        OwnedValue::Array(arr) => {
            if arr.is_empty() {
                with_container_tag(value, comments, "[]".to_string())
            } else if in_flow || is_flow_safe(value, comments) {
                // Flow style for nested in flow context
                let ci = flow_continuation(indent, &config.indent_str);
                let child_indent = flow_child_indent(&ci, &config.indent_str);
                let mut items: Vec<_> = arr
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let elem_comments = comments.at_index(i);
                        let item = emit_yaml_value_at_depth(
                            v,
                            elem_comments,
                            config,
                            &child_indent,
                            true,
                            depth + 1,
                            &ci,
                        );
                        // `[&x 1, *x]` — a flow item's own anchor sits
                        // immediately before it (#763), the DOM twin of
                        // `write_yaml_child_inline` in `light.rs`.
                        let item = match elem_comments.declared_anchor() {
                            Some(anchor) => format!("&{anchor} {item}"),
                            None => item,
                        };
                        flow_item(item, v, elem_comments, None)
                    })
                    .collect();
                // #8783, #9045: a flow sequence below its mapping key embeds its head comments inside `[`.
                if depth > 0 && !comments.meta().value_head().is_empty() {
                    if let Some(first) = items.first_mut() {
                        if first.head.is_empty() {
                            first.head = comments.meta().value_head().to_vec();
                        }
                    }
                }
                let rendered = render_flow('[', ']', items, &ci, owner_indent);
                with_container_tag(value, comments, rendered)
            } else {
                // Block style sequence
                let items: Vec<(String, bool)> = arr
                    .iter()
                    .enumerate()
                    .map(|(i, v)| {
                        let elem_comments = comments.at_index(i);
                        let rendered = if defers_to_own_block(v, elem_comments) {
                            // Both arms below share this same 2-column
                            // "compact" offset — the `- ` prefix's own
                            // width, not a full `config.indent_str` step
                            // (#785/#1362) — so it's computed once here
                            // rather than separately in each arm.
                            let compact_indent = format!("{indent}  ");
                            // An anchor written on the item's own line
                            // (`- &x\n  ...`) takes the slot the compact
                            // form would otherwise put the value's first
                            // field/element in, so the value defers to its
                            // own line below — at the same 2-column compact
                            // width as an unanchored compact element (#1362),
                            // not a full indent step — mirroring
                            // `stream_yaml_value`'s sequence arm in
                            // `light.rs`, which real yq is pinned against
                            // (#763).
                            let tag = block_container_tag(v, elem_comments);
                            // Same "compact" rule whether or not the dash line carries an
                            // anchor/tag header or held comments: the value's own content aligns
                            // under the `- ` prefix's 2-column width, not a full
                            // `config.indent_str` step (#785, #1362). `owner_indent` is forwarded
                            // unchanged: it only says where a flow collection with comments closes
                            // (#1881).
                            let val = emit_yaml_value_at_depth(
                                v,
                                elem_comments,
                                config,
                                &compact_indent,
                                false,
                                depth + 1,
                                owner_indent,
                            );
                            // The element's own comment goes on its own line rather than glued
                            // onto its last grandchild's line (#793).
                            let val =
                                append_own_comment_line(val, elem_comments.own(), &compact_indent);
                            let dash_comment =
                                elem_comments.meta().value_head().first().map(String::as_str);
                            let dash_foot = elem_comments.meta().value_foot();
                            if elem_comments.declared_anchor().is_some()
                                || tag.is_some()
                                || dash_comment.is_some()
                                || !dash_foot.is_empty()
                            {
                                format_block_seq_dash_header(
                                    indent,
                                    elem_comments.declared_anchor(),
                                    tag.as_deref(),
                                    dash_comment,
                                    dash_foot,
                                    &val,
                                )
                            } else {
                                let first_line =
                                    val.strip_prefix(compact_indent.as_str()).unwrap_or(&val);
                                format!("{indent}- {first_line}")
                            }
                        } else {
                            // A block scalar's content sits two columns in from its
                            // `- `, whatever the indent width (#2707); every other
                            // scalar ignores the indent it is handed.
                            let flow_collection = elem_comments.style() == "flow"
                                && matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_));
                            let val_indent =
                                if flow_collection || matches!(v, OwnedValue::String(_)) {
                                    format!("{indent}  ")
                                } else {
                                    format!("{indent}{}", config.indent_str)
                                };
                            // A flow collection in a sequence item continues two
                            // columns in and closes at the sequence's own indent
                            // (#2708); everything else steps from its own indent.
                            let item = emit_yaml_value_at_depth(
                                v,
                                elem_comments,
                                config,
                                &val_indent,
                                false,
                                depth + 1,
                                if flow_collection
                                    || !matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_))
                                {
                                    indent
                                } else {
                                    &val_indent
                                },
                            );
                            let item = with_foot_trailing_comma(
                                item,
                                flow_collection
                                    && matches!(v, OwnedValue::Object(o) if !o.is_empty() || elem_comments.meta().has_validated_merge())
                                    && !elem_comments.meta().foot_comment().is_empty(),
                            );
                            let comment_suffix = trailing_comment_suffix(elem_comments, indent);
                            let anchor = anchor_decl_prefix(elem_comments);
                            entry_line(indent, "-", &anchor, item, &comment_suffix)
                        };
                        let rendered = prepend_head_comment_lines(
                            rendered,
                            elem_comments.meta().head_comment(),
                            indent,
                        );
                        // #6334: the foot of a last element that is itself a collection, when
                        // nothing follows in the document, flushes at document end below a blank
                        // line at column 0.
                        if i + 1 == arr.len()
                            && elem_comments.style() != "flow"
                            && !elem_comments.meta().foot_comment().is_empty()
                            && (matches!(v, OwnedValue::Array(a) if !a.is_empty())
                                || matches!(v, OwnedValue::Object(o) if !o.is_empty() || elem_comments.meta().has_validated_merge()))
                        {
                            append_foot_comment_lines(
                                rendered + "\n",
                                elem_comments.meta().foot_comment(),
                                "",
                            )
                        } else {
                            append_foot_comment_lines(
                                rendered,
                                elem_comments.meta().foot_comment(),
                                indent,
                            )
                        }
                    })
                    .collect();
                join_block_entries(items)
            }
        }
        OwnedValue::Object(obj) => {
            let validated_merge = comments
                .meta()
                .merge_record()
                .filter(|r| r.folded_keys.is_some());
            if obj.is_empty() && validated_merge.is_none() {
                if depth > 0 && !comments.meta().value_head().is_empty() {
                    // #8783, #9045: an empty flow mapping below its key embeds its head comments inside `{}`.
                    let ci = flow_continuation(indent, &config.indent_str);
                    let mut rendered = String::from("{");
                    for line in comments.meta().value_head() {
                        rendered.push('\n');
                        if !line.is_empty() {
                            rendered.push_str(&ci);
                            rendered.push_str(line);
                        }
                    }
                    rendered.push_str("\n}");
                    with_container_tag(value, comments, rendered)
                } else {
                    with_container_tag(value, comments, "{}".to_string())
                }
            } else if in_flow || is_flow_safe(value, comments) {
                // Flow style for nested in flow context
                let ci = flow_continuation(indent, &config.indent_str);
                let child_indent = flow_child_indent(&ci, &config.indent_str);
                let render_flow_field = |(k, v, live, ordinal, note): ObjectEntry<'_>| {
                    let kc = key_comments_of(comments, k, live, ordinal);
                    let key = match note {
                        // Step 5 of ADR-0034: `{? [1, 2] : a}`, as yq writes a collection key.
                        Some(KeyNote::Collection(key)) => {
                            match collection_key_text(key, config, &ci, &child_indent, true, depth)
                            {
                                Ok(text) => format!("? {text} "),
                                Err(simple) => simple.to_string(),
                            }
                        }
                        _ => with_key_anchor(
                            kc,
                            k,
                            emit_quoted_key(kc, k, true, config.json_sourced_floats, note),
                            true,
                        ),
                    };
                    let field_comments = field_comments_of(comments, k, live, ordinal);
                    let val = emit_yaml_value_at_depth(
                        v,
                        field_comments,
                        config,
                        &child_indent,
                        true,
                        depth + 1,
                        &ci,
                    );
                    // `{x: &y 1, z: *y}` (#763).
                    let anchor = anchor_decl_prefix(field_comments);
                    let key_comment = if matches!(note, Some(KeyNote::Collection(_))) {
                        None
                    } else {
                        kc.key_comment(k)
                    };
                    let mut item = flow_item(
                        format!("{key}:{anchor} {val}"),
                        v,
                        field_comments,
                        key_comment,
                    );
                    // #9970: a collection prints its own inside its brackets, above.
                    if !item.container {
                        item.value_head = field_comments.meta().value_head().to_vec();
                    }
                    item
                };
                let mut entries: Vec<_> = match validated_merge {
                    Some(record) => collect_folded_emit_items(obj, record, config.sort_keys)
                        .into_iter()
                        .map(|item| match item {
                            MappedEmitItem::Merge(entry) => render_flow_merge_entry(entry),
                            MappedEmitItem::Local(k, v) => {
                                render_flow_field((k, v, true, 0, written_note(k, obj.key_note(k))))
                            }
                        })
                        .collect(),
                    None => ObjectEntries::of(obj, comments, config.sort_keys)
                        .map(render_flow_field)
                        .collect(),
                };
                // #8783, #9045: a flow mapping below its mapping key embeds its head comments inside `{`.
                if depth > 0 && !comments.meta().value_head().is_empty() {
                    if let Some(first) = entries.first_mut() {
                        if first.head.is_empty() {
                            first.head = comments.meta().value_head().to_vec();
                        }
                    }
                }
                let rendered = render_flow('{', '}', entries, &ci, owner_indent);
                with_container_tag(value, comments, rendered)
            } else {
                // Block style mapping
                let render_block_field = |(k, v, live, ordinal, note): ObjectEntry<'_>,
                                          next_has_head: bool,
                                          is_last: bool,
                                          carried_foot: &[String]|
                 -> ((String, bool), Vec<String>) {
                    let kc = key_comments_of(comments, k, live, ordinal);
                    // #1485/#1881: rounded up from the field's own
                    // column -- see `compact_child_indent`.
                    //
                    // #7025 (`-c`): a block sequence under a key sits two columns left of
                    // where the default puts it: at that column less two, whatever column the
                    // key is at (measured against yq at `-I 2`, 3, 4 and 6 over ten nestings
                    // of mappings and sequences).
                    let base_indent = compact_child_indent(indent, &config.indent_str);
                    // The key scalar of an explicit key is built from the uncompacted
                    // column, as yq builds it (#8785): `-c` shortens only a sequence under a
                    // simple key.
                    let val_indent = base_indent.clone();
                    // #3587: a key go-yaml cannot write as a simple key (a line break, over
                    // 128 bytes) is `? key` and the `:` on a line of its own at the
                    // mapping's column. A key with no style of its own (JSON or computed,
                    // or cleared by `-P`, #6230) takes go-yaml's choice of scalar when it
                    // holds a break (or comes from JSON), keeping any `&anchor` and tag in
                    // front (#4913); a YAML key keeps the spelling it was written in (#4950).
                    let unstyled_key =
                        kc.key_style(k).is_empty() || kc.key_style(k) == KEY_STYLE_STRING;
                    // Step 5 of ADR-0034: a collection key is the node it is, after `? `, and an
                    // empty one a simple key.
                    let collection_key = match note {
                        Some(KeyNote::Collection(key)) => Some(collection_key_text(
                            key,
                            config,
                            indent,
                            &val_indent,
                            false,
                            depth,
                        )),
                        _ => None,
                    };
                    // An alias key is `*name` however long its target is (#5469).
                    let explicit_key = if let Some(text) = &collection_key {
                        text.clone().ok()
                    } else if go_yaml_key_is_simple(k) || kc.key_alias(k).is_some() {
                        None
                    } else if unstyled_key
                        && (config.json_sourced_floats
                            || k.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']))
                    {
                        // A YAML key too long for a simple key but with no break keeps
                        // the text it was written with: go-yaml's choice would quote a
                        // key that reads as a number, which it did not (#4950).
                        go_yaml_explicit_key_scalar(
                            k,
                            &val_indent,
                            block_digit(config, &val_indent, indent),
                        )
                        .map(|scalar| with_key_anchor(kc, k, scalar, false))
                    } else if let Some(scalar) = matches!(kc.key_style(k), "literal" | "folded")
                        .then(|| {
                            go_yaml_block_scalar(
                                k,
                                kc.key_style(k) == "folded",
                                &val_indent,
                                block_digit(config, &val_indent, indent),
                            )
                        })
                        .flatten()
                    {
                        // #5450, #7032: a literal or folded block key keeps its block style as an
                        // explicit key when it holds a line break or is over 128 bytes.
                        Some(with_key_anchor(kc, k, scalar, false))
                    } else if let Some(scalar) = (kc.key_style(k) == "single")
                        .then(|| {
                            go_yaml_single_quoted_line_feed(k, &val_indent).or_else(|| {
                                go_yaml_unicode_separator_scalar(
                                    k,
                                    &val_indent,
                                    config.indent_str.len(),
                                )
                            })
                        })
                        .flatten()
                    {
                        // #6075, #4913: a source single-quoted key with an empty line or a
                        // Unicode line separator keeps its quotes across the break, the
                        // continuation one step in.
                        Some(with_key_anchor(kc, k, scalar, false))
                    } else {
                        Some(with_key_anchor(
                            kc,
                            k,
                            emit_quoted_key(kc, k, false, config.json_sourced_floats, note),
                            false,
                        ))
                    }
                    .map(|scalar| format!("? {scalar}\n{indent}"));
                    let is_explicit_key = explicit_key.is_some();
                    // `--tab` is succinctly's own flag (yq has none), so there is nothing to
                    // compare a compact tab layout with: it stays as it was.
                    let compact_here = config.compact_seq_indent
                        && !is_explicit_key
                        && !config.indent_str.starts_with('\t')
                        && matches!(v, OwnedValue::Array(a) if !a.is_empty());
                    let val_indent = if compact_here {
                        base_indent[..base_indent.len().saturating_sub(2)].to_string()
                    } else {
                        base_indent
                    };
                    let key = explicit_key.unwrap_or_else(|| match &collection_key {
                        Some(Err(simple)) => simple.to_string(),
                        _ => with_key_anchor(
                            kc,
                            k,
                            emit_quoted_key(kc, k, false, config.json_sourced_floats, note),
                            false,
                        ),
                    });
                    let field_comments = field_comments_of(comments, k, live, ordinal);
                    let value_head = field_comments.meta().value_head();
                    let comment_suffix = trailing_comment_suffix(field_comments, indent);
                    let anchor = anchor_decl_prefix(field_comments);
                    // Check if value needs to be on next line - a
                    // flow-styled container stays on the key's own line
                    // instead, the same as a scalar (#739), and so does
                    // an alias, however large its target (#763).
                    let defers_block = defers_to_own_block(v, field_comments);
                    let rendered = if defers_block {
                        // A comment trailing the key's own line, when the
                        // value is deferred to the next line, belongs to
                        // the key, not the value (#765).
                        let key_comment_suffix = kc
                            .key_comment(k)
                            .map_or_else(String::new, |c| comment_suffix_text(c, indent));
                        // For nested containers, emit one `config.indent_str`
                        // step deeper, which handles its own indentation.
                        // The value's own comment goes on its own line
                        // rather than glued onto its last grandchild's
                        // line (#793).
                        let val = emit_yaml_value_at_depth(
                            v,
                            field_comments,
                            config,
                            &val_indent,
                            false,
                            depth + 1,
                            &val_indent,
                        );
                        let val = append_own_comment_line(val, field_comments.own(), &val_indent);
                        let val = if !value_head.is_empty()
                            && !val.trim_start_matches([' ', '\t', '\n']).starts_with('#')
                        {
                            prepend_head_comment_lines(val, value_head, &val_indent)
                        } else {
                            val
                        };
                        let val = if carried_foot.is_empty() {
                            val
                        } else {
                            let carried_foot = without_trailing_blank(carried_foot);
                            prepend_head_comment_lines(val, carried_foot, indent)
                        };
                        // `&x` goes before the key's own comment, not
                        // after it: a `#` runs to end of line, so the
                        // reverse order would bury the anchor inside the
                        // comment text (#763).
                        let tag = block_container_tag(v, field_comments)
                            .map_or_else(String::new, |tag| format!(" {tag}"));
                        // #8785: the first entry sits where the rest do, at `val_indent`, so
                        // the `:` is padded out to that column; `val_indent` is the key's
                        // column rounded up to a multiple of the step, which can leave less
                        // than the one space `: ` needs (`-I 3` below a sequence item), and
                        // under `--tab` space padding cannot align with `\t` continuations
                        // (#8797), so in either case the entry starts on the next line.
                        let room = val_indent.len().saturating_sub(indent.len());
                        if is_explicit_key
                            && anchor.is_empty()
                            && tag.is_empty()
                            && key_comment_suffix.is_empty()
                            && value_head.is_empty()
                            && carried_foot.is_empty()
                            && !config.indent_str.starts_with('\t')
                            && room >= 2
                        {
                            // `? key` / `: a: 1`: the value's first entry shares the
                            // `:` line (#3587). With an anchor, tag or comment it starts on
                            // the next line, as yq's does.
                            let first = val.strip_prefix(val_indent.as_str()).unwrap_or(&val);
                            let pad = " ".repeat(room - 1);
                            format!("{indent}{key}:{pad}{first}")
                        } else {
                            format!("{indent}{key}:{anchor}{tag}{key_comment_suffix}\n{val}")
                        }
                    } else if let Some(kc) = kc.key_comment_if_value_absent(k) {
                        // The deferred value materialized as nothing at
                        // all - the key's own comment stands alone with
                        // no value token, matching real yq (#765). An
                        // anchor on that absent value still writes
                        // (`? k # c\n: &anc` -> `k: &anc # c`), the DOM
                        // twin of `write_deferred_value`'s own rule
                        // (#1077/#1113).
                        format!("{indent}{key}:{anchor}{}", comment_suffix_text(kc, indent))
                    } else {
                        // A flow collection closes at its mapping's own indent
                        // (#2708); everything else steps from its own.
                        let val = emit_yaml_value_at_depth(
                            v,
                            field_comments,
                            config,
                            &val_indent,
                            false,
                            depth + 1,
                            if field_comments.style() == "flow"
                                || !matches!(v, OwnedValue::Array(_) | OwnedValue::Object(_))
                            {
                                indent
                            } else {
                                &val_indent
                            },
                        );
                        let val = with_foot_trailing_comma(
                            val,
                            field_comments.alias_name().is_none()
                                && field_comments.style() == "flow"
                                && matches!(v, OwnedValue::Object(o) if !o.is_empty() || field_comments.meta().has_validated_merge())
                                && !field_comments.meta().value_foot().is_empty(),
                        );
                        // The value's own comment takes priority; fall
                        // back to the key's own comment when the value
                        // has none - covers an explicit key's trailing
                        // comment (`? k # key comment\n: v\n`), which
                        // otherwise has no write site once key and
                        // value collapse onto one output line (#795).
                        // A no-op for the ordinary implicit-key case
                        // (`comment_suffix` is already non-empty then).
                        let comment_suffix = if comment_suffix.is_empty() {
                            // A scalar keeps both of a key's comments, the second on a
                            // line of its own (`b: 5 # floated` / `# own`). A flow
                            // container's key comment has already been deferred onto a
                            // later mapping entry by `defer_held_line_comments` (#8999);
                            // an empty block container kept here under rule 4(a) keeps
                            // its first comment line only (or none when it carries value
                            // head comments of its own, #8783).
                            let scalar = !matches!(v, OwnedValue::Object(_) | OwnedValue::Array(_));
                            if !scalar
                                && !value_head.is_empty()
                                && field_comments.alias_name().is_none()
                            {
                                String::new()
                            } else {
                                kc.key_comment(k).map_or_else(String::new, |c| {
                                    if scalar {
                                        comment_suffix_text(c, indent)
                                    } else {
                                        format!(" {}", c.split('\n').next().unwrap_or_default())
                                    }
                                })
                            }
                        } else {
                            comment_suffix
                        };
                        entry_line(indent, &format!("{key}:"), &anchor, val, &comment_suffix)
                    };
                    let meta = field_comments.meta();
                    let rendered =
                        prepend_head_comment_lines(rendered, meta.head_comment(), indent);
                    let (rendered, had_foot) = if meta.foot_comment().is_empty()
                        && meta.value_foot().is_empty()
                        && value_head.is_empty()
                        && (defers_block || carried_foot.is_empty())
                    {
                        (rendered, false)
                    } else {
                        let embedded_value_head = defers_block
                            || (field_comments.alias_name().is_none()
                                && (matches!(v, OwnedValue::Array(a) if !a.is_empty() && is_flow_safe(v, field_comments))
                                    || matches!(v, OwnedValue::Object(o) if o.is_empty() || is_flow_safe(v, field_comments))));
                        append_mapping_entry_comments(
                            rendered,
                            meta,
                            carried_foot,
                            MappingEntryCommentFlags {
                                defers_block,
                                is_last,
                                embedded_value_head,
                                next_has_head,
                            },
                            indent,
                        )
                    };
                    // #7025 (`-c` at `-I 2`): the foot comment of the sequence's last item is
                    // written at the key's own column, where yq puts a blank line before the
                    // next entry, as it does after an entry's own foot.
                    let compact_foot = compact_here
                        && val_indent.len() == indent.len()
                        && matches!(v, OwnedValue::Array(a)
                            if field_comments.style() != "flow"
                                && !field_comments
                                    .at_index(a.len() - 1)
                                    .meta()
                                    .foot_comment()
                                    .is_empty());
                    let next_carried = if defers_block && !is_last && !meta.value_foot().is_empty()
                    {
                        meta.value_foot().to_vec()
                    } else {
                        Vec::new()
                    };
                    ((rendered, had_foot || compact_foot), next_carried)
                };
                let mut carried: Vec<String> = Vec::new();
                let items: Vec<(String, bool)> = match validated_merge {
                    Some(record) => {
                        let emit_items = collect_folded_emit_items(obj, record, config.sort_keys);
                        emit_items
                            .iter()
                            .enumerate()
                            .map(|(entry_idx, item)| match item {
                                MappedEmitItem::Merge(entry) => {
                                    carried.clear();
                                    render_block_merge_entry(entry, config, indent)
                                }
                                MappedEmitItem::Local(k, v) => {
                                    let next_has_head = emit_items.get(entry_idx + 1).is_some_and(
                                        |next| match next {
                                            MappedEmitItem::Merge(entry) => {
                                                !entry.head_comment.is_empty()
                                            }
                                            MappedEmitItem::Local(nk, _) => {
                                                !field_comments_of(comments, nk, true, 0)
                                                    .meta()
                                                    .head_comment()
                                                    .is_empty()
                                            }
                                        },
                                    );
                                    let (out, next) = render_block_field(
                                        (k, v, true, 0, written_note(k, obj.key_note(k))),
                                        next_has_head,
                                        entry_idx + 1 == emit_items.len(),
                                        &carried,
                                    );
                                    carried = next;
                                    out
                                }
                            })
                            .collect()
                    }
                    None => {
                        let entries: Vec<_> =
                            ObjectEntries::of(obj, comments, config.sort_keys).collect();
                        entries
                            .iter()
                            .enumerate()
                            .map(|(entry_idx, &entry)| {
                                let next_has_head = entries.get(entry_idx + 1).is_some_and(
                                    |&(nk, _, nlive, nord, _)| {
                                        !field_comments_of(comments, nk, nlive, nord)
                                            .meta()
                                            .head_comment()
                                            .is_empty()
                                    },
                                );
                                let (out, next) = render_block_field(
                                    entry,
                                    next_has_head,
                                    entry_idx + 1 == entries.len(),
                                    &carried,
                                );
                                carried = next;
                                out
                            })
                            .collect()
                    }
                };
                join_block_entries(items)
            }
        }
    }
}

/// One entry emitted for a mapping whose `<<` merge record passed soundness (#8721).
pub(super) enum MappedEmitItem<'a> {
    Merge(&'a MergeEntryRecord),
    Local(&'a str, &'a OwnedValue),
}

/// Builds the exact ordered list of `Merge` and `Local` entries to emit for a mapping with a
/// validated `MappingMergeRecord` (#8721).
fn collect_folded_emit_items<'a>(
    obj: &'a ObjectMap,
    record: &'a MappingMergeRecord,
    sort_keys: bool,
) -> Vec<MappedEmitItem<'a>> {
    let folded_keys = record.folded_keys.as_deref().unwrap_or(&[]);
    folded_emit_items(obj, record, folded_keys, sort_keys)
}

/// [`collect_folded_emit_items`] for folded keys not yet stored on `record`.
pub(super) fn folded_emit_items<'a>(
    obj: &'a ObjectMap,
    record: &'a MappingMergeRecord,
    folded_keys: &[String],
    sort_keys: bool,
) -> Vec<MappedEmitItem<'a>> {
    let folded: std::collections::BTreeSet<&str> = folded_keys.iter().map(String::as_str).collect();
    let is_folded = |k: &str| folded.contains(k);
    let mut items: Vec<MappedEmitItem<'a>> = Vec::with_capacity(obj.len() + 1);
    let mut emitted_locals: std::collections::BTreeSet<&str> = std::collections::BTreeSet::new();

    for slot in &record.slots {
        match slot {
            MergeSlotRecord::Merge(entry) => items.push(MappedEmitItem::Merge(entry)),
            MergeSlotRecord::Local(k) => {
                if !is_folded(k) {
                    if let Some(v) = obj.get(k.as_str()) {
                        if emitted_locals.insert(k.as_str()) {
                            items.push(MappedEmitItem::Local(k, v));
                        }
                    }
                }
            }
        }
    }

    // Append any newly added local keys (e.g. `.y.new = 5`) or diverged overrides (e.g.
    // `.y |= . + {r: 3}`) after the recorded slots, matching yq.
    for (k, v) in obj {
        if !is_folded(k) && emitted_locals.insert(k) {
            items.push(MappedEmitItem::Local(k, v));
        }
    }

    if sort_keys {
        items.sort_by(|a, b| {
            let ka = match a {
                MappedEmitItem::Merge(_) => "<<",
                MappedEmitItem::Local(k, _) => k,
            };
            let kb = match b {
                MappedEmitItem::Merge(_) => "<<",
                MappedEmitItem::Local(k, _) => k,
            };
            ka.cmp(kb)
        });
    }
    items
}

/// Renders one folded `!!merge <<: ...` entry inside a flow mapping (#8721).
fn render_flow_merge_entry(entry: &MergeEntryRecord) -> FlowItem {
    let text = if entry.is_sequence {
        let aliases: Vec<String> = entry.anchors.iter().map(|a| format!("*{a}")).collect();
        format!("!!merge <<: [{}]", aliases.join(", "))
    } else {
        format!("!!merge <<: *{}", entry.anchors[0])
    };
    FlowItem {
        text,
        comment: entry
            .line_comment
            .clone()
            .or_else(|| entry.key_comment.clone()),
        container: false,
        mapping: false,
        head: entry.head_comment.clone(),
        foot: entry.foot_comment.clone(),
        value_head: Vec::new(),
    }
}

/// Renders one folded `!!merge <<: ...` entry inside a block mapping (#8721).
fn render_block_merge_entry(
    entry: &MergeEntryRecord,
    config: &OutputConfig,
    indent: &str,
) -> (String, bool) {
    let rendered = if !entry.is_sequence {
        let comment_suffix = entry
            .line_comment
            .as_deref()
            .or(entry.key_comment.as_deref())
            .map_or_else(String::new, |c| comment_suffix_text(c, indent));
        format!("{indent}!!merge <<: *{}{comment_suffix}", entry.anchors[0])
    } else if entry.seq_is_flow || entry.anchors.is_empty() {
        let aliases: Vec<String> = entry.anchors.iter().map(|a| format!("*{a}")).collect();
        let comment_suffix = entry
            .line_comment
            .as_deref()
            .or(entry.key_comment.as_deref())
            .map_or_else(String::new, |c| comment_suffix_text(c, indent));
        format!(
            "{indent}!!merge <<: [{}]{comment_suffix}",
            aliases.join(", ")
        )
    } else {
        let base_indent = compact_child_indent(indent, &config.indent_str);
        let compact_here = config.compact_seq_indent && !config.indent_str.starts_with('\t');
        let val_indent = if compact_here {
            &base_indent[..base_indent.len().saturating_sub(2)]
        } else {
            &base_indent
        };
        let key_comment_suffix = entry
            .key_comment
            .as_deref()
            .map_or_else(String::new, |c| comment_suffix_text(c, indent));
        let seq_lines = entry
            .anchors
            .iter()
            .map(|a| format!("{val_indent}- *{a}"))
            .collect::<Vec<_>>()
            .join("\n");
        let block = format!("{indent}!!merge <<:{key_comment_suffix}\n{seq_lines}");
        append_own_comment_line(block, entry.line_comment.as_deref(), val_indent)
    };
    let rendered = prepend_head_comment_lines(rendered, &entry.head_comment, indent);
    append_foot_comment_lines(rendered, &entry.foot_comment, indent)
}

/// Quote a YAML string if needed.
fn yaml_quote_string(s: &str) -> String {
    // Check if string needs quoting
    if s.is_empty() {
        return "''".to_string();
    }

    // Check for special YAML values that need quoting
    let lower = s.to_lowercase();
    let needs_quoting = lower == "null"
        || lower == "true"
        || lower == "false"
        || lower == "~"
        || lower == ".nan"
        || lower == ".inf"
        || lower == "-.inf"
        || s.parse::<f64>().is_ok()
        || s.starts_with('*')
        || s.starts_with('&')
        || s.starts_with('!')
        || s.starts_with('%')
        || s.starts_with('@')
        || s.starts_with('`')
        || s.starts_with('|')
        || s.starts_with('>')
        || s.starts_with('[')
        || s.starts_with('{')
        || s.starts_with('"')
        || s.starts_with('\'')
        || s.starts_with('#')
        || s.starts_with('-') && (s.len() == 1 || s.chars().nth(1) == Some(' '))
        || s.starts_with('?') && (s.len() == 1 || s.chars().nth(1) == Some(' '))
        || s.starts_with(':') && (s.len() == 1 || s.chars().nth(1) == Some(' '))
        || s.contains(": ")
        || s.contains(" #")
        || s.contains(['\n', '\r', '\t', '\u{85}', '\u{2028}', '\u{2029}'])
        || s.ends_with(':')
        || s.ends_with(' ');

    if needs_quoting {
        yaml_double_quote_escaped(s)
    } else {
        s.to_string()
    }
}

/// Double-quote `s`, escaping as needed — the actual quoting mechanics
/// [`yaml_quote_string`]'s heuristic falls back to whenever it decides
/// quoting is required, factored out so [`yaml_quote_string_with_style`]
/// can also reach it directly to *force* double-quote style regardless of
/// whether the heuristic alone would have required it (#739).
fn yaml_double_quote_escaped(s: &str) -> String {
    // go-yaml's own escape letters (`\0`, `\a`, `\e`, `\x7F`, `\N`, ...), not a
    // `\xNN` for every control character: the form `--eval-all`'s owned-value writer
    // already used, so the two routes agree on a NUL (#4380).
    go_yaml_double_quoted_scalar(s)
}

/// Single-quote `s`, doubling embedded single quotes per YAML's escaping
/// rule. Only meaningful when [`can_single_quote`] agrees this is safe (a
/// single-quoted flow scalar has no escape sequence for control
/// characters).
fn yaml_single_quote_escaped(s: &str) -> String {
    let mut result = String::with_capacity(s.len() + 2);
    result.push('\'');
    for c in s.chars() {
        if c == '\'' {
            result.push_str("''");
        } else {
            result.push(c);
        }
    }
    result.push('\'');
    result
}

/// Whether `s` can round-trip through single-quote style at all — a
/// single-quoted YAML scalar has no escape syntax for control characters
/// (no `\n`, `\t`, ...), unlike double-quoted — and go-yaml's emitter writes nothing it will not
/// write raw there either (a C1 control, U+FEFF, a character outside the BMP; #4858).
/// U+0085, U+2028 and U+2029 are line breaks: raw on one line, U+0085 reads back as a space and the
/// other two end an implicit key (#10056). The callers that can continue on another line write
/// U+2028 and U+2029 single-quoted before they ask this.
pub(super) fn can_single_quote(s: &str) -> bool {
    !s.chars()
        .any(|c| c.is_ascii_control() || matches!(c, '\u{85}' | '\u{2028}' | '\u{2029}'))
        && !succinctly::yaml::has_unwritable_char(s)
}

/// A flow collection's element, with the line comment it carries (#2708): the text is the
/// element as the emitter wrote it. For a mapping entry whose value is not a collection,
/// `key_comment` supplies the fallback line comment when the value has none (#6334).
fn flow_item(
    text: String,
    value: &OwnedValue,
    comments: &CommentTree,
    key_comment: Option<&str>,
) -> FlowItem {
    let container = comments.alias_name().is_none()
        && matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_));
    let comment = comments
        .own()
        .or_else(|| key_comment.filter(|_| !container))
        .map(str::to_string);
    FlowItem {
        text,
        comment,
        container,
        mapping: comments.alias_name().is_none()
            && matches!(value, OwnedValue::Object(o) if !o.is_empty() || comments.meta().has_validated_merge()),
        // #6334: a mapping entry's are its key's, which the tree keeps on the value's node.
        head: comments.meta().head_comment().to_vec(),
        foot: comments.meta().foot_comment().to_vec(),
        value_head: Vec::new(),
    }
}

/// A flow collection nested in the one continuing at `continuation` continues at the
/// next multiple of the indent width above it -- go-yaml's
/// `indent = width * ((indent + width) / width)`, which only differs from adding a
/// step when `continuation` is not itself a multiple (a `- ` offset under `-I3`).
fn flow_child_indent(continuation: &str, step: &str) -> String {
    let width = step.len();
    if width == 0 {
        return continuation.to_string();
    }
    " ".repeat(width * ((continuation.len() + width) / width))
}

/// go-yaml writes a `,` before the `}` of a non-empty flow mapping that owns a foot comment
/// (`- {a: 1,}` with `# c` under it, #5058; or a flow mapping value whose own foot comment came
/// from a sequence item copy, #9045), which yq reads back as the same mapping. Skips a mapping
/// whose closing `}` is already on its own line (`{a: 1, # c\n}`). `owns_foot` is the ownership test.
pub(super) fn with_foot_trailing_comma(mut rendered: String, owns_foot: bool) -> String {
    if owns_foot && rendered.ends_with('}') && !rendered.ends_with("\n}") {
        rendered.insert(rendered.len() - 1, ',');
    }
    rendered
}

/// The tag a non-empty block container carries on its header line: the explicit tag
/// it was written with (`!Foo`, #4078), or the `!!seq`/`!!map` of `style = "tagged"`
/// (#4066). `None` for any other node. An empty or flow container prints its tag
/// inline instead ([`with_container_tag`]).
pub(super) fn block_container_tag(value: &OwnedValue, comments: &CommentTree) -> Option<String> {
    if !defers_to_own_block(value, comments) {
        return None;
    }
    container_tag(value, comments)
}

/// The tag a container carries: its explicit one, else the derived one under
/// `style = "tagged"`.
fn container_tag(value: &OwnedValue, comments: &CommentTree) -> Option<String> {
    if let Some(tag) = comments.meta().tag() {
        return Some(tag.to_string());
    }
    if comments.style() != "tagged" {
        return None;
    }
    match value {
        OwnedValue::Array(_) => Some("!!seq".to_string()),
        OwnedValue::Object(_) => Some("!!map".to_string()),
        _ => None,
    }
}

/// `rendered` (a flow or empty container) behind its tag (see [`container_tag`]);
/// unchanged for an untagged node. Out of line so the recursive emitter's frame
/// stays small.
#[inline(never)]
fn with_container_tag(value: &OwnedValue, comments: &CommentTree, rendered: String) -> String {
    match container_tag(value, comments) {
        Some(tag) => format!("{tag} {rendered}"),
        None => rendered,
    }
}

/// The header line of a block container that has an anchor, a tag or both:
/// `&x`, `!!map` or `&x !!map`.
#[inline(never)]
pub(super) fn block_header(anchor: Option<&str>, tag: Option<&str>) -> String {
    match (anchor, tag) {
        (Some(anchor), Some(tag)) => format!("&{anchor} {tag}"),
        (Some(anchor), None) => format!("&{anchor}"),
        (None, Some(tag)) => tag.to_string(),
        (None, None) => String::new(),
    }
}

/// Format a block sequence item whose `-` line carries an anchor/tag header, a held dash line
/// comment, or a carried foot comment before the item's block body (#763, #1362, #6334).
#[cold]
#[inline(never)]
fn format_block_seq_dash_header(
    indent: &str,
    anchor: Option<&str>,
    tag: Option<&str>,
    dash_comment: Option<&str>,
    dash_foot: &[String],
    val: &str,
) -> String {
    let header = block_header(anchor, tag);
    let mut line = if header.is_empty() {
        format!("{indent}-")
    } else {
        format!("{indent}- {header}")
    };
    if let Some(comment) = dash_comment {
        line.push_str(&comment_suffix_text(comment, indent));
    }
    let line = append_foot_comment_lines(line, dash_foot, indent).0;
    format!("{line}\n{val}")
}

/// Whether an integer literal's text reads back as something other than an integer, which only
/// yq's own arithmetic writes (`0x-10`, #3027). Out of line, with [`tagged_int_literal`], so the
/// recursive emitter's frame stays small.
#[inline(never)]
fn int_literal_reads_back_as_string(literal: &str) -> bool {
    succinctly::yaml::int_text_reads_back_as_string(literal)
}

/// `literal` behind the `!!int` tag that keeps it an integer.
#[inline(never)]
fn tagged_int_literal(literal: &str) -> String {
    format!("!!int {literal}")
}

/// A scalar behind its tag (#4066, #4078): the explicit tag it was written with
/// (`!Ref`, `!!str`), verbatim, or under `style = "tagged"` the tag of its current
/// value type. `None` for a container (its tag goes on the header line, see
/// [`block_container_tag`]) and for a scalar with neither.
///
/// An explicit tag keeps the value's own style and spelling (`!!str 1`,
/// `!Sub "x-${A}"`, `!Ref Param`); a *derived* one is not quoted for reading back as
/// another type (`!!str 1`, `!!str null`), only for what the syntax needs
/// (`!!str 'x: y'`), a multi-line string is a block scalar (`!!str |-`), and the
/// empty string is the tag alone. A whole computed float already carries its own
/// `!!float` ([`format_float_yq_yaml_nested`]), which must not be doubled.
#[inline(never)]
fn emit_tagged_scalar(
    value: &OwnedValue,
    comments: &CommentTree,
    config: &OutputConfig,
    indent: &str,
    in_flow: bool,
    depth: usize,
    owner_indent: &str,
) -> Option<String> {
    if matches!(value, OwnedValue::Array(_) | OwnedValue::Object(_)) {
        return None;
    }
    if let Some(tag) = comments.meta().tag() {
        // The text a tag write left on a scalar whose value it still names (`!!int True`, #9441).
        let written = tagged_spelling(comments.meta(), value).or_else(|| {
            comments
                .meta()
                .spelling()
                .filter(|spelling| spelling_names_value(spelling, value))
        });
        let quoted = |q: fn(&str) -> String| {
            written
                .map(str::to_string)
                .or_else(|| plain_scalar_text(value))
                .map(|text| q(&text))
        };
        let text =
            if let (OwnedValue::String(s), "" | "flow" | "tagged") = (value, comments.style()) {
                tagged_string_text(
                    s,
                    indent,
                    block_digit(config, indent, owner_indent),
                    in_flow,
                )?
            } else if let Some(text) = match comments.style() {
                // A non-string behind a tag that was quoted in the source
                // (`!!int "2"`, `!!bool "true"`) stays quoted, as yq keeps it.
                "double" => quoted(yaml_double_quote_escaped),
                "single" => quoted(yaml_single_quote_escaped),
                _ => None,
            } {
                text
            } else if let (Some(spelling), "" | "flow" | "tagged") = (written, comments.style()) {
                // Quoted where the syntax needs it: text written quoted (`!!null "[x"`) may have
                // taken a plain node's place, or flow context.
                tagged_string_text(
                    spelling,
                    indent,
                    block_digit(config, indent, owner_indent),
                    in_flow,
                )?
            } else {
                // Without the tag (and without a derived one), or it would print twice.
                let style = if comments.style() == "tagged" {
                    ""
                } else {
                    comments.style()
                };
                let bare = CommentTree::leaf(comments.meta().with_tag(None).with_style(style));
                let text = emit_yaml_value_at_depth(
                    value,
                    &bare,
                    config,
                    indent,
                    in_flow,
                    depth,
                    owner_indent,
                );
                // The explicit tag replaces the `!!float` a nested whole float adds itself, the
                // `!!int` a negative hex or octal result does (#3027) and the `!!bool` of a `yes`.
                match text
                    .strip_prefix("!!float ")
                    .or_else(|| text.strip_prefix("!!int "))
                    .or_else(|| text.strip_prefix("!!bool "))
                {
                    Some(spelling) => spelling.to_string(),
                    None => text,
                }
            };
        return Some(join_tag(tag, text));
    }
    // How the node was spelled in the source (`~`, `True`, `.5`), when that still names
    // its value (#3028). Empty for an empty value, written as nothing in block context.
    let spelled = comments
        .meta()
        .spelling()
        .filter(|spelling| spelling_names_value(spelling, value))
        .map(|spelling| {
            if spelling.is_empty() && in_flow {
                "null"
            } else {
                spelling
            }
        });
    if comments.style() != "tagged" {
        return matches!(comments.style(), "" | "flow" | VALUE_STYLE_UNWRAPPED_TAGGED)
            .then(|| spelled.map(str::to_string))
            .flatten();
    }
    let (tag, text) = match value {
        OwnedValue::SpelledScalar(kind, _) => {
            return emit_tagged_scalar(
                &kind.canonical(),
                comments,
                config,
                indent,
                in_flow,
                depth,
                owner_indent,
            );
        }
        OwnedValue::Null => ("!!null", "null".to_string()),
        OwnedValue::Bool(b) => ("!!bool", b.to_string()),
        OwnedValue::Int(n) => ("!!int", n.to_string()),
        OwnedValue::Float(f) if f.is_nan() || f.is_infinite() => (
            "!!float",
            nonfinite_display_string::<YqSemantics>(*f).to_string(),
        ),
        OwnedValue::Float(f) => {
            let spelling = format_float_yq_yaml_nested(*f);
            (
                "!!float",
                spelling
                    .strip_prefix("!!float ")
                    .unwrap_or(&spelling)
                    .to_string(),
            )
        }
        OwnedValue::NumberLiteral(repr, literal) => match repr {
            NumberRepr::Float(f) if f.is_nan() || f.is_infinite() => (
                "!!float",
                nonfinite_literal_display(*f, literal).to_string(),
            ),
            NumberRepr::Float(_) => ("!!float", literal.to_string()),
            NumberRepr::Int(_) => ("!!int", literal.to_string()),
        },
        OwnedValue::String(s) => {
            return Some(join_tag(
                "!!str",
                tagged_string_text(
                    s,
                    indent,
                    block_digit(config, indent, owner_indent),
                    in_flow,
                )?,
            ));
        }
        OwnedValue::Array(_) | OwnedValue::Object(_) => return None,
    };
    Some(join_tag(tag, spelled.map_or(text, str::to_string)))
}

/// Whether a plain scalar written `spelling` in the source still names `value`: the
/// DOM writer prints the spelling back only for a node whose value it did not change
/// (`True` for `true`, `0x1F` for 31), never for one a write replaced (#3028).
pub(super) fn spelling_names_value(spelling: &str, value: &OwnedValue) -> bool {
    match (resolve_plain_yq(spelling), value) {
        (ResolvedScalar::Null, OwnedValue::Null) => true,
        // ADR-0028: a spelled null names the spelling only while it is its own; another one
        // (`.b = .a`) prints the value's text.
        (ResolvedScalar::Null, OwnedValue::SpelledScalar(_, text)) => spelling == &**text,
        (ResolvedScalar::Bool(a), OwnedValue::Bool(b)) => a == *b,
        (ResolvedScalar::Bool(_), OwnedValue::SpelledScalar(_, text)) => spelling == &**text,
        // A spelled integer is a literal (#2802); a bare `Int` is a computed one, which yq
        // prints canonically wherever it lands (`.a = (.f + 0)` over `a: 0x1f` is `a: 31`).
        (ResolvedScalar::Int(a), OwnedValue::NumberLiteral(NumberRepr::Int(b), _)) => a == *b,
        // Likewise a spelled float (`+2.0`, `.5`, #1356): the bare `Float` at its position is a
        // computed one (`map_values(. + 0)` over `a: +2.0` is `a: !!float 2`). So do the digits of
        // an integer past `i64`, whose double a small sum does not change (#10222).
        (ResolvedScalar::Float(_), OwnedValue::Float(_))
            if succinctly::yaml::is_spelled_float(spelling)
                || succinctly::yaml::overflowed_int_json_text(spelling).is_some() =>
        {
            false
        }
        (
            ResolvedScalar::Float(a),
            OwnedValue::Float(b) | OwnedValue::NumberLiteral(NumberRepr::Float(b), _),
        ) => a == *b || (a.is_nan() && b.is_nan()),
        (ResolvedScalar::Str, OwnedValue::String(s)) => {
            spelling == &**s && succinctly::jq::yq_bad_int_spelling(spelling).is_some()
        }
        _ => false,
    }
}

/// The text a `!!bool`, `!!null`, `!!int -0`, or `!!float 0x1F` node was written with, while the
/// node still holds that type (#8524, #8259, #9286). A `!!float` spelled as an integer (`0x1F`,
/// `+1`, `01`) resolves to a float its own text does not name. Under `!!bool`/`!!null` any text is a value (`!!bool maybe` is false,
/// `!!null zzz` is null), and `!!int -0` resolves to `Int(0)` (normalized to
/// `NumberLiteral(Int(0), "0")` through the reindex bridge) while `source_spelling` keeps `"-0"`
/// (which resolves to `!!float`, so restyling keeps `!!int`). A spelling that names the other
/// boolean is a stale one.
pub(super) fn tagged_spelling<'m>(meta: &'m NodeMeta, value: &OwnedValue) -> Option<&'m str> {
    let spelling = meta.spelling()?;
    let holds = match (meta.tag()?, value) {
        ("!!null", OwnedValue::Null) => true,
        ("!!bool", OwnedValue::Bool(b)) => !matches!(
            resolve_plain_yq(spelling),
            ResolvedScalar::Bool(other) if other != *b
        ),
        // The value's own text (#6292); another one is stale.
        (
            "!!bool",
            OwnedValue::SpelledScalar(
                succinctly::jq::ScalarKind::True | succinctly::jq::ScalarKind::False,
                text,
            ),
        ) => spelling == &**text,
        ("!!int", OwnedValue::Int(0) | OwnedValue::NumberLiteral(NumberRepr::Int(0), _))
            if spelling == "-0" =>
        {
            true
        }
        ("!!float", OwnedValue::Float(f) | OwnedValue::NumberLiteral(NumberRepr::Float(f), _)) => {
            // `-0` is a float that prints as `0` (#9441).
            (spelling == "-0" && *f == 0.0)
                || matches!(resolve_plain_yq(spelling), ResolvedScalar::Int(n) if n as f64 == *f)
        }
        _ => false,
    };
    holds.then_some(spelling)
}

/// `tag` then `text`, or the tag alone when there is no text.
fn join_tag(tag: &str, text: String) -> String {
    if text.is_empty() {
        tag.to_string()
    } else {
        format!("{tag} {text}")
    }
}

/// The indentation indicator a block scalar at `indent` needs when its first line starts with a
/// blank: its content's column less that of the node it hangs from, `owner_indent` (#8750).
/// That is one indent step under a mapping key, and two under a `- `, whatever `-I` is. A scalar
/// with no owner to count from (the root) takes the step.
fn block_digit(config: &OutputConfig, indent: &str, owner_indent: &str) -> usize {
    match indent
        .chars()
        .count()
        .saturating_sub(owner_indent.chars().count())
    {
        0 => config.indent_str.len(),
        digit => digit,
    }
}

/// A string as it is written behind a tag that already says it is a string: not
/// quoted for reading back as another type, a block scalar when it has a line break,
/// and `''` rather than nothing for the empty string inside a flow collection, where
/// a tag alone would run into the delimiter.
fn tagged_string_text(s: &str, indent: &str, digit: usize, in_flow: bool) -> Option<String> {
    let text = if s.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}']) {
        if let Some(scalar) = go_yaml_unicode_separator_scalar(s, indent, digit) {
            scalar
        } else if in_flow {
            go_yaml_double_quoted_scalar(s)
        } else {
            go_yaml_block_scalar(s, false, indent, digit)
                .unwrap_or_else(|| go_yaml_double_quoted_scalar(s))
        }
    } else {
        go_yaml_tagged_str_scalar(s, in_flow)?
    };
    Some(if text.is_empty() && in_flow {
        "''".to_string()
    } else {
        text
    })
}

/// The style to write the string `value` in: its own, or [`VALUE_STYLE_STRING`] for one with no
/// quoting to keep that is known to be a string (`TimeMark::Text`, #10091).
///
/// `.a = "2027-01-01"`, `{"a": "0b11"}` and `strenv(D)` are `!!str` in yq, which quotes text that
/// would read back as another type. A string with no mark may be a plain scalar of the document, and
/// keeps the text rule of `go_yaml_dom_scalar`.
#[inline(never)]
fn known_string_style(value: &OwnedValue, style: &'static str) -> &'static str {
    match value {
        OwnedValue::String(s)
            if matches!(style, "" | "flow") && s.time_mark() == jq::TimeMark::Text =>
        {
            VALUE_STYLE_STRING
        }
        _ => style,
    }
}

/// A string scalar as the DOM writer prints it: a block scalar when its style is
/// `literal`/`folded` (#2707), or when it has no style of its own and holds a line
/// break, which is what go-yaml does with it (`.b = "x\ny"` is `b: |-`). Inside a flow
/// collection, or for a string go-yaml cannot write as a block, a requested block
/// style falls back to double quotes (yq: `["1"]`) and anything else keeps
/// [`yaml_quote_string_with_style`]'s answer.
fn emit_string_scalar(
    s: &str,
    style: &str,
    in_flow: bool,
    config: &OutputConfig,
    indent: &str,
    owner_indent: &str,
) -> String {
    if !in_flow {
        let folded = match style {
            "literal" => Some(false),
            "folded" => Some(true),
            "" | "flow" | VALUE_STYLE_STRING if s.contains('\n') => Some(false),
            _ => None,
        };
        if let Some(folded) = folded {
            if let Some(block) =
                go_yaml_block_scalar(s, folded, indent, block_digit(config, indent, owner_indent))
            {
                return block;
            }
        }
    }
    // #6058: a source single-quoted scalar with a line feed keeps its quotes across the break.
    if style == "single" {
        if let Some(scalar) = go_yaml_single_quoted_line_feed(s, indent) {
            return scalar;
        }
    }
    // U+2028/U+2029 alone: single quotes across lines where go-yaml allows them (#3587), and a
    // source single-quoted scalar is spelled the same way (#4865).
    if matches!(style, "" | "flow" | "single" | VALUE_STYLE_STRING) {
        if let Some(scalar) = go_yaml_unicode_separator_scalar(s, indent, config.indent_str.len()) {
            return scalar;
        }
    }
    if matches!(style, "literal" | "folded")
        || (matches!(style, "" | "flow" | VALUE_STYLE_STRING)
            && s.contains(['\n', '\r', '\u{85}', '\u{2028}', '\u{2029}'])
            && go_yaml_forces_double_quotes(s))
    {
        return go_yaml_double_quoted_scalar(s);
    }
    yaml_quote_string_with_style(s, style, in_flow, config.json_sourced_floats)
}

/// One `key:` or `-` entry line: `{indent}{lead}{anchor} {value}{comment}`, with nothing after
/// the lead for an empty value (`push:`, #3028). Out of line so the recursive emitter's frame
/// stays small (see `emit_yaml_value_panics_past_nesting_depth_limit_1017`, which overflows
/// under coverage instrumentation otherwise).
#[inline(never)]
fn entry_line(
    indent: &str,
    lead: &str,
    anchor: &str,
    value: String,
    comment_suffix: &str,
) -> String {
    if value.is_empty() {
        format!("{indent}{lead}{anchor}{comment_suffix}")
    } else {
        format!(
            "{indent}{lead}{anchor} {}",
            with_trailing_comment(value, comment_suffix)
        )
    }
}

/// `rendered` followed by a trailing comment. A block scalar's header is its first
/// line, and that is where its first comment line goes (`a: | # c`); any further
/// comment lines follow the body so they cannot become scalar content or break
/// read-back (ADR-0018 rule 4(a), matching `light.rs`, #8999). Anywhere else the
/// comment goes at the end.
pub(super) fn with_trailing_comment(rendered: String, comment_suffix: &str) -> String {
    if comment_suffix.is_empty() {
        return rendered;
    }
    // The header can be behind a tag (`!foo |-`, `!!str |-` under `style = "tagged"`, #4066).
    if opens_block_scalar(&rendered) {
        if let Some((header, body)) = rendered.split_once('\n') {
            return match comment_suffix.split_once('\n') {
                Some((first, rest)) => {
                    // Omit any leading blank line before continuation comments right after a
                    // block scalar body: for keep-chomping (`|+`/`>+`) a blank line before a
                    // column-0 comment is parsed as an extra trailing newline in the scalar.
                    let rest = rest.trim_start_matches('\n');
                    format!("{header}{first}\n{body}\n{rest}")
                }
                None => format!("{header}{comment_suffix}\n{body}"),
            };
        }
    }
    format!("{rendered}{comment_suffix}")
}

/// Quote a YAML string the way [`yaml_quote_string`] does, except honoring
/// a known original style (`"single"`/`"double"`, from [`CommentTree`]'s
/// per-node style — see [`CommentTree::style`]) when there is one and it's
/// safe to reproduce, instead of always falling back to the plain-or-
/// double-quote heuristic. This is what makes an untouched sibling of a
/// write keep its original quote style rather than losing it entirely —
/// `yaml_quote_string`'s heuristic alone only adds quotes where structurally
/// *required*, which is not the same as matching what the source actually
/// wrote (#739's `'single'` repro needs quotes at all, not just safe ones).
///
/// Any other style (`""`, `"flow"`; `"literal"`/`"folded"` are block scalars,
/// written by [`emit_string_scalar`] before this is reached, #2707) falls back
/// to the plain heuristic unchanged; so does [`VALUE_STYLE_STRING`] (`-P`'s "a quoted string, quoting stripped", #3614),
/// as a string known not to be a plain scalar of another type.
fn yaml_quote_string_with_style(s: &str, style: &str, in_flow: bool, json_sourced: bool) -> String {
    // No empty-string special case needed here (unlike `yaml_quote_string`
    // below): every arm already renders `""` correctly on its own -
    // `yaml_double_quote_escaped`/`yaml_single_quote_escaped` produce
    // `""`/`''` for an empty `s`, and the `_` fallback defers to
    // `yaml_quote_string`, which has its own empty-string case. A
    // short-circuit here that always returned `''` regardless of `style`
    // used to flip an untouched double-quoted empty string to single-quote
    // style on a sibling write (found in review).
    match style {
        "single" if can_single_quote(s) => yaml_single_quote_escaped(s),
        "double" => yaml_double_quote_escaped(s),
        // #3588: no style to preserve, so the choice is the encoder's own -- plain, single
        // or double quotes exactly as go-yaml picks them (`go_yaml_dom_scalar`, which also
        // decides what a YAML plain scalar that yq types is) -- rather than
        // `yaml_quote_string`'s approximation, which wrote a date or a number-shaped string
        // bare and chose single or double quotes by a different rule. What it declines (a
        // line break, which go-yaml writes as a block scalar, or a YAML plain scalar yq
        // types as a timestamp or `1_000`) keeps the old text.
        //
        // #3614: a quoted string `-P` stripped ([`VALUE_STYLE_STRING`]) is known to be a string, so
        // it is written as a JSON-sourced one is: plain unless that would read back as another
        // type (a timestamp, `1_000`).
        _ => go_yaml_dom_scalar(
            s,
            in_flow,
            json_sourced || style == VALUE_STYLE_STRING,
            false,
        )
        .unwrap_or_else(|| yaml_quote_string(s)),
    }
}

/// The note `key` is written by: under `--jq-extensions`, a bare identifier key (`{true: 5}`) is
/// parsed as a literal string key even though yq writes it plain, so non-integer `KeyNote::Str`
/// notes stay ignored there (#8137). Everywhere else, every `KeyNote::Str` counts so string keys
/// that read as another type (`"1.50"`, `"True"`, `"null"`, `"~"`, `"0x1"`) stay quoted (#4136).
fn written_note<'a>(key: &str, note: Option<&'a KeyNote>) -> Option<&'a KeyNote> {
    if JQ_EXTENSION_KEYS.load(std::sync::atomic::Ordering::Relaxed)
        && matches!(note, Some(KeyNote::Str))
        && !key.parse::<i64>().is_ok_and(|n| n.to_string() == key)
    {
        return None;
    }
    note
}

/// Whether the run writes with `-P`, which puts every collection key in block style: yq keeps a flow
/// key's style otherwise (step 5 of ADR-0034, #6547). One flag for the run, as `-P` is.
pub(super) static PRETTY_PRINT: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// The collection key `key` of a mapping whose `:` stands at `indent`, as yq writes it (step 5 of
/// ADR-0034, #6547).
///
/// `Ok` is what follows the `? ` of a block mapping, with the blanks that put a block key's first
/// line at `child_indent`, where its other lines stand; in a flow mapping (`in_flow`) it is the
/// flow collection. `Err` is an empty list or mapping, which yq writes as a simple key.
fn collection_key_text(
    key: &CollectionKey,
    config: &OutputConfig,
    indent: &str,
    child_indent: &str,
    in_flow: bool,
    depth: usize,
) -> Result<String, &'static str> {
    let value = succinctly::jq::eval_generic::collection_key_value(&key.node);
    match &value {
        OwnedValue::Array(items) if items.is_empty() => return Err("[]"),
        OwnedValue::Object(members) if members.is_empty() => return Err("{}"),
        _ => {}
    }
    let flow = in_flow || (key.flow && !PRETTY_PRINT.load(std::sync::atomic::Ordering::Relaxed));
    let mut tree = CommentTree::empty();
    if flow {
        tree.set_meta(NodeMeta::empty().with_style("flow"));
    }
    let text = emit_yaml_value_at_depth(
        &value,
        &tree,
        config,
        child_indent,
        flow,
        depth + 1,
        child_indent,
    );
    if flow {
        return Ok(text);
    }
    let first = text.strip_prefix(child_indent).unwrap_or(&text);
    let blanks = child_indent
        .len()
        .saturating_sub(indent.len())
        .saturating_sub(2);
    Ok(format!("{}{first}", " ".repeat(blanks)))
}

/// Quote a mapping key for YAML emission, keeping an explicitly tagged plain `<<` (`!!str <<`,
/// `!!merge <<`, `!custom <<`) unquoted behind its tag while quoting any untagged string `"<<"`
/// key (#8740). An untagged key is written as the type `note` says it has, where the tree's record
/// is of another or has none: a key a filter added, or took from another mapping (#6547).
fn emit_quoted_key(
    kc: &CommentTree,
    k: &str,
    flow: bool,
    json_sourced: bool,
    note: Option<&KeyNote>,
) -> String {
    let style = match (kc.key_style(k), note) {
        ("", Some(KeyNote::Str)) if kc.key_tag(k).is_none() => KEY_STYLE_STRING,
        ("single" | "double" | "literal" | "folded" | KEY_STYLE_STRING, Some(KeyNote::Plain))
            if kc.key_tag(k).is_none() =>
        {
            ""
        }
        (style, _) => style,
    };
    if k == "<<" && style.is_empty() && kc.key_tag(k).is_some() {
        return String::from("<<");
    }
    yaml_quote_key(
        k,
        style,
        flow,
        json_sourced && note != Some(&KeyNote::Plain),
    )
}

/// Quote a YAML key if needed.
///
/// #3588: a key is a string with no style of its own here, so it takes the encoder's
/// choice (`flow` is whether it sits in a `{...}` mapping), except for what
/// `go_yaml_dom_scalar` leaves to this writer: a key with a line break, which go-yaml writes
/// in `? ` explicit-key syntax (#3587) and which is double-quoted on one line here, every break
/// escaped (#10056), and the empty key of a YAML document. A key reaches this writer as its
/// display text, with no record of whether it was a string, so in a YAML
/// document one spelled like a number, a bool, a null or a timestamp (`200: ok`, `~: v`) is echoed as it is rather than quoted
/// into a string key; `json_sourced` lifts that, since a JSON key is always a string.
///
/// #3601: a key the source quoted carries that `style` and is written as it was, and is
/// known to be a string - see [`CommentTree::key_style`].
pub(super) fn yaml_quote_key(s: &str, style: &str, flow: bool, json_sourced: bool) -> String {
    // #3601: a key that was quoted in the source keeps its quoting, as a value does
    // (`yaml_quote_string_with_style`) - and it is known to be a string, which the
    // typed-key guard below cannot tell, so `"1": 3` stays a string key.
    match style {
        "single" if can_single_quote(s) => return yaml_single_quote_escaped(s),
        "double" | "literal" | "folded" => return yaml_double_quote_escaped(s),
        KEY_STYLE_PLAIN_MERGE => return String::from("<<"),
        // `-P` stripped the quoting but not the fact that the key is a string, so it
        // is written the way go-yaml writes any string: plain unless that would read
        // back as another type.
        KEY_STYLE_STRING => {
            if let Some(scalar) = go_yaml_dom_scalar(s, flow, true, true) {
                return scalar;
            }
        }
        _ => {}
    }
    // #8740: any untagged `"<<"` key without `KEY_STYLE_PLAIN_MERGE` is a string key (computed or
    // newly written) and must stay quoted so it does not read back as a YAML merge key.
    if s == "<<" {
        return String::from("\"<<\"");
    }
    if let Some(scalar) = go_yaml_dom_scalar(s, flow, json_sourced, true) {
        return scalar;
    }
    if s.is_empty() {
        return "''".to_string();
    }
    yaml_double_quote_escaped(s)
}

/// A document as yq's `-C` prints it (#5416): the comments and `---` lines kept from before it, in
/// grey and apart from it; then the document, colored by its tokens, with `trailing` comments
/// added to its text; or, for a scalar result, `body` as it is.
pub(super) fn colorize_yaml_document(
    leading: &str,
    body: &str,
    trailing: &str,
    bare_scalar: bool,
) -> String {
    let mut result = String::with_capacity((leading.len() + body.len() + trailing.len()) * 2);
    go_yaml_color::color_leading_content(leading, &mut result);
    if bare_scalar {
        result.push_str(body);
        return result;
    }
    let mut colorizer = YamlColorizer::default();
    colorizer.push_str(body, &mut result);
    if !trailing.is_empty() {
        let mut fed = String::new();
        go_yaml_color::color_trailing_content(trailing, &mut fed);
        colorizer.push_str(&fed, &mut result);
    }
    colorizer.finish(&mut result);
    result
}

/// Colorize YAML text as yq's `-C` does (#5416).
#[cfg(test)]
pub(super) fn colorize_yaml(yaml: &str) -> String {
    let mut result = String::with_capacity(yaml.len() * 2);
    let mut colorizer = YamlColorizer::default();
    colorizer.push_str(yaml, &mut result);
    colorizer.finish(&mut result);
    result
}
