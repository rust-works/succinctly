//! Generic traits for document navigation.
//!
//! These traits abstract over JSON and YAML cursor-based navigation,
//! allowing the jq evaluator to work with either format without
//! intermediate conversion.

#[cfg(not(test))]
use alloc::vec;
#[cfg(not(test))]
use alloc::{borrow::Cow, boxed::Box, string::String, vec::Vec};

use indexmap::IndexMap;
#[cfg(test)]
use std::borrow::Cow;

use super::error::{debug_assert_materialization_error, EvalError};
use super::stream::{StreamFailure, StreamResult};
use super::value::OwnedValue;
use super::EvalSemantics;

/// Indentation configuration for cursor/lazy streaming output.
///
/// `width` is the number of `unit` characters written per nesting level;
/// `width == 0` means compact/flow style (no newlines, no indentation).
/// `unit` is `' '` for ordinary space-indented output and `'\t'` for
/// `--tab`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndentSpec {
    /// Number of `unit` characters per indentation level.
    pub width: usize,
    /// The character repeated `width` times per level.
    pub unit: char,
}

impl IndentSpec {
    /// Compact/flow style: no indentation, no newlines.
    pub const COMPACT: Self = Self {
        width: 0,
        unit: ' ',
    };

    /// `width` spaces per indentation level.
    pub fn spaces(width: usize) -> Self {
        Self { width, unit: ' ' }
    }

    /// The `-I`/`--tab` CLI flags' shared YAML-output rule (#1486, #1575,
    /// #1685, #2606): `--tab` means exactly one tab per level regardless of
    /// `indent`'s value; otherwise the width table is pinned straight from
    /// real yq's own dependency source (`go.yaml.in/yaml/v4`,
    /// v4.53.3) -- `internal/libyaml/representer.go`'s
    /// `Representer.init` (`if r.Indent == 0 { r.Indent = 4 }`) composed
    /// with `internal/libyaml/emitter.go`'s own clamp
    /// (`if emitter.BestIndent < 2 || emitter.BestIndent > 9 {
    /// emitter.BestIndent = 2 }`): `0 -> 4`, `1 -> 2`, `2..=9 -> n`,
    /// `>= 10 -> 2`. Swept all 150 `tests/data/yq-golden` inputs against
    /// this table with zero divergences (#2606) -- the "irregular
    /// per-level quirk" this doc comment used to describe as an unmodeled,
    /// out-of-scope residual was go-yaml's ordinary
    /// `indent = BestIndent * ((indent + BestIndent) / BestIndent)`
    /// rounding, which succinctly's own YAML emitter already reproduces at
    /// every width; only the `0 -> 4` mapping itself was ever missing.
    ///
    /// Takes primitive `indent`/`tab` rather than a whole CLI-args struct:
    /// this is a library-crate (`src/jq/`) type, and the parsed args live in
    /// the `succinctly-cli` binary crate (`src/bin/succinctly/yq_runner.rs`),
    /// which cannot be depended on here. Shared by that binary's own
    /// `OutputConfig::compute_indent_str` (DOM output path) and its M2
    /// streaming fast path's indent setup -- previously two independently
    /// hand-encoded copies of this exact rule (#1685), the third recurrence
    /// of the same duplication in that file's history.
    ///
    /// JSON has no such table (`-I1 -o=json` genuinely indents 1 space per
    /// level in real yq, unbounded above, and `-I0 -o=json` means
    /// compact/flow, handled separately) -- this constructor is
    /// YAML-specific, not a general `-I`-flag-to-`IndentSpec` conversion.
    pub fn for_yaml(indent: u8, tab: bool) -> Self {
        if tab {
            return Self {
                width: 1,
                unit: '\t',
            };
        }
        let width = match indent {
            0 => 4,
            1 => 2,
            2..=9 => indent as usize,
            _ => 2,
        };
        Self::spaces(width)
    }

    /// Whether this spec requests compact/flow-style output (no newlines).
    #[inline]
    pub fn is_compact(&self) -> bool {
        self.width == 0
    }
}

/// Which value-formatting convention JSON output should use (#1576).
///
/// Covers finite number literals, control-character escaping, and
/// duplicate object keys. One enum selects all three rather than three
/// independent parameters, because a *mode* picks the whole bundle at
/// once -- but the bundle is per-mode, not per-flag: `--preserve-input`
/// moves jq mode between two of these variants without ever reaching
/// yq's, since the escape table is a mode rule (ADR-0018) and
/// `--preserve-input` is documented to affect numbers and duplicate keys
/// only (#2209).
///
/// **Contract for consumers** (#2874): this value is the single key for the
/// whole bundle -- read the axis you need through
/// [`Self::preserves_source_values`] / [`Self::uses_jq_escape_table`], or
/// match the variants exhaustively; never re-derive the split from a
/// separate `bool` or a `== Preserve` test. #2209 was exactly such a
/// two-variant check silently missing a new case, and until #2874 this
/// decision was still re-derived independently at four sites from a
/// predecessor bool. Where a consumer matches exhaustively, adding a fourth
/// variant is a compile error there by design -- that is the property this
/// type exists to provide, so prefer the match to a helper call wherever
/// the consumer genuinely has a per-variant answer.
///
/// One consumer is deliberately *not* keyed on it:
/// [`OwnedValue::to_json_yq`](crate::jq::OwnedValue) hardcodes jq's escape
/// table for every variant in its formatting family, so mapping `Preserve`
/// onto it would assert a false equivalence. The CLI's raw-byte-echo fast
/// paths (`can_use_raw_identity`/`stream_json`/`write_json_string_pretty`/
/// `write_json_string_zero_copy`) used to have the same bug in the other
/// direction, reading the preserve axis where they meant the escape one --
/// fixed in #2985 via [`Self::del_needs_escaping`].
///
/// - `Preserve`: echo the document's source number spelling verbatim
///   (`1e100` stays `1e100`), use yq's escape table (no `\b`/`\f` short
///   forms, DEL left raw), and keep every occurrence of a repeated object
///   key -- real yq's own convention (#1008), and the only one
///   `yq_runner.rs` ever selects, since yq has no `jq_compat` concept.
///   Despite the name, this is *yq's* bundle -- jq mode never selects it,
///   not even under `--preserve-input` (see `JqPreserveInput`).
/// - `JqPreserveInput`: jq mode's `--preserve-input`/
///   `SUCCINCTLY_PRESERVE_INPUT=1`. Echoes the source number spelling and
///   keeps repeated object keys, exactly like `Preserve` -- but uses
///   **jq's** escape table, like `JqCompat`. The escape table is a mode
///   rule, and `--preserve-input` is documented (`docs/reference/
///   environment-variables.md`) to preserve numbers and escape sequences,
///   never to adopt the *other* tool's escape convention. Before #2209
///   `jq_runner.rs` selected `Preserve` here, which silently rendered jq
///   mode's strings through yq's table on the cursor-streaming path
///   (the `\b` short form widened to its `\u0008` long form, and DEL
///   left raw) while every other jq-mode writer
///   kept jq's -- a divergence from real jq visible on any
///   navigation-only filter (`.a`, `.`, `first(.a)`).
/// - `JqCompat`: canonicalize number literals the way real jq's own reader
///   does (`format_number_jq_compat` -- strips a redundant leading zero,
///   canonicalizes exponent notation), use jq's escape table (`\b`/`\f`
///   short forms, DEL escaped rather than left raw), and collapse a
///   repeated object key to one field (first position, last value, exactly
///   `IndexMap::insert` semantics, matching
///   `EvalSemantics::COLLAPSE_DUPLICATE_KEYS`) -- real jq's default output
///   convention, matching `stream_owned_value_json_jq`'s escaping and
///   `format_number_jq_compat`'s reformatting, both already used by the
///   jq CLI's non-streaming `print_json` path. `jq_runner.rs` selects this
///   unless `--preserve-input`/`SUCCINCTLY_PRESERVE_INPUT=1` is set, in
///   which case it selects `JqPreserveInput` instead (#2209 -- never
///   `Preserve`, which would cross into yq's escape table).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonConvention {
    Preserve,
    JqPreserveInput,
    JqCompat,
}

impl JsonConvention {
    /// Whether number literals and repeated object keys are echoed from the
    /// source rather than canonicalized/collapsed -- true for both of the
    /// `--preserve-input`-shaped conventions, false only for `JqCompat`.
    ///
    /// Exists so the several sites that care about *that* axis alone don't
    /// each have to spell out a two-variant pattern (and silently miss the
    /// new variant the way a `== Preserve` check would, #2209).
    #[must_use]
    pub fn preserves_source_values(self) -> bool {
        matches!(self, Self::Preserve | Self::JqPreserveInput)
    }

    /// Whether strings are escaped with jq's table (`\b`/`\f` short forms,
    /// DEL escaped) rather than yq's. A *mode* rule, independent of
    /// [`Self::preserves_source_values`] -- that independence is exactly
    /// what #2209 fixed.
    #[must_use]
    pub fn uses_jq_escape_table(self) -> bool {
        matches!(self, Self::JqCompat | Self::JqPreserveInput)
    }

    /// Whether the writer prints a value more than jq's print depth down as
    /// `<skipped: too deep>` (#5497): jq's two conventions do, yq's `Preserve` prints it whole.
    /// They are the conventions [`Self::uses_jq_escape_table`] names, jq's writer's, so it is
    /// one predicate under two names.
    pub fn skips_past_print_depth(self) -> bool {
        self.uses_jq_escape_table()
    }

    /// Whether a raw DEL byte (`0x7f`) found in `bytes` needs escaping on
    /// output under this convention (#2985). Only a jq-escape-table
    /// convention re-encodes DEL at all -- `Preserve` (yq's own) always
    /// leaves it raw regardless of content -- so this is
    /// [`Self::uses_jq_escape_table`] short-circuited before the byte scan,
    /// not a third independent axis.
    ///
    /// Centralizes the one check every raw-byte-echo fast path
    /// (`can_use_raw_identity`/`stream_json`/`write_json_string_pretty`/
    /// `write_json_string_zero_copy`) needs before it can skip its own
    /// per-byte escaping and echo a span verbatim -- each of those
    /// independently got this wrong at least once during #2985 by reading
    /// [`Self::preserves_source_values`] or comparing `== JqCompat`
    /// directly instead. A future fast path calling this instead of
    /// re-deriving the check can't reintroduce that mixup.
    #[must_use]
    pub fn del_needs_escaping(self, bytes: &[u8]) -> bool {
        self.uses_jq_escape_table() && bytes.contains(&0x7f)
    }
}

#[cfg(test)]
mod indent_spec_tests {
    use super::IndentSpec;

    /// #2606: the width table pinned straight from real yq's own
    /// dependency source (go-yaml v4.0.0-rc.4) -- `0 -> 4`, `1 -> 2`,
    /// `2..=9 -> n` unchanged, `>= 10 -> 2`. `-I0` used to clamp to 2 like
    /// `-I1` (the #1685 rule this test used to pin); real yq's own `-I0`
    /// is byte-identical to its `-I4`, confirmed live and swept across all
    /// 150 `tests/data/yq-golden` inputs with zero divergences.
    #[test]
    fn for_yaml_width_table_2606() {
        assert_eq!(IndentSpec::for_yaml(0, false), IndentSpec::spaces(4));
        assert_eq!(IndentSpec::for_yaml(1, false), IndentSpec::spaces(2));
        for indent in 2u8..=9 {
            assert_eq!(
                IndentSpec::for_yaml(indent, false),
                IndentSpec::spaces(indent as usize),
                "indent={indent}"
            );
        }
        for indent in [10u8, 11, 100, 255] {
            assert_eq!(
                IndentSpec::for_yaml(indent, false),
                IndentSpec::spaces(2),
                "indent={indent}"
            );
        }
    }

    /// `--tab` means exactly one tab per level regardless of `-I`'s value,
    /// including the values that would otherwise clamp.
    #[test]
    fn for_yaml_tab_ignores_indent_value_1685() {
        for indent in [0u8, 1, 2, 4] {
            assert_eq!(
                IndentSpec::for_yaml(indent, true),
                IndentSpec {
                    width: 1,
                    unit: '\t'
                },
                "indent={indent}"
            );
        }
    }
}

/// Derive a [`DocumentCursor::document_token`] from the index a cursor
/// borrows and that index's BP bit length (#2072).
///
/// One definition rather than one per format, so the two cannot drift into
/// disagreeing about what "same document" means. The address alone already
/// separates any two indices that are alive at once; the bit length is
/// mixed in as a cheap second opinion for the one case an address cannot
/// cover -- an index dropped and another built in its place. The address is
/// rotated by half a word first, so its low alignment bits (always zero,
/// and so carrying no information) end up in the high half rather than
/// sitting where the length is xored in. See
/// [`DocumentCursor::document_token`]'s own doc comment for why this is
/// deliberately not a security boundary.
#[inline]
#[must_use]
pub fn document_token_of<T>(index: &T, bp_bit_len: usize) -> usize {
    let addr = core::ptr::addr_of!(*index) as usize;
    addr.rotate_left(usize::BITS / 2) ^ bp_bit_len
}

/// A cursor for navigating an indexed document.
///
/// Provides tree navigation operations that work in O(1) time
/// using the underlying balanced parentheses structure.
pub trait DocumentCursor: Sized + Copy + Clone {
    /// The value type returned by this cursor.
    type Value: DocumentValue<Cursor = Self>;

    /// Get the value at the current cursor position.
    fn value(&self) -> Self::Value;

    /// Navigate to the first child of a container.
    fn first_child(&self) -> Option<Self>;

    /// Navigate to the next sibling.
    fn next_sibling(&self) -> Option<Self>;

    /// Navigate to the previous sibling; `None` at a first child.
    ///
    /// Both indexed formats lay an object member out as two consecutive
    /// siblings, key then value (`uncons` is defined that way), so the key
    /// node of a member *value* is exactly its previous sibling -- the O(1)
    /// answer that `eval_generic`'s `cursor_slot` would otherwise need a scan
    /// of the parent's members for (#2763).
    fn prev_sibling(&self) -> Option<Self>;

    /// Navigate to the parent container.
    fn parent(&self) -> Option<Self>;

    /// Whether a container this cursor stands on materializes one entry per
    /// child, so the length of its owned value *is* its child count (#3483):
    /// an object holds one key per member pair, and two members can only
    /// share a key by the map coming up short. `eval_generic::anchor_step`
    /// reads that as "no member is shadowed" without decoding a single key.
    ///
    /// **Contract for an implementor answering `true`:** the owned value of an
    /// object has exactly one entry per *distinct* display key
    /// ([`key_display_string`]) of its members and no others, and an array
    /// has one element per child cursor in `first_child`/`next_sibling`
    /// order. Nothing checks this; the differential test in `eval_generic`
    /// (`anchor_step_by_nodes_agrees_with_the_generic_walk_3483`) is the
    /// place to add a format that claims it.
    ///
    /// Conservative in the safe direction: `false` (the default) sends the
    /// caller to the walk that decodes every key. JSON answers `true`. YAML
    /// does not claim it -- a `<<` merge key can add entries no member of
    /// the mapping spells, so a duplicate and a merged-in key could cancel
    /// in the count.
    fn materializes_members_one_to_one(&self) -> bool {
        false
    }

    /// Whether this cursor's semi-index structural tag is an object or `null`, checked without
    /// decoding the element's contents (#8650). Conservative default `false`.
    fn is_object_or_null_tag(&self) -> bool {
        false
    }

    /// jq's message when its parser, reading the text a top-level value at a time, refuses the
    /// top-level value this cursor is a node of, or one before it, for nesting past its limit
    /// (`Exceeds depth limit for parsing at line 1, column 257`), or `None` (#8330). The library's
    /// jq-mode cursor entries refuse such a cursor before the program runs, as jq 1.7.1 and
    /// `succinctly jq` do; a value before the refused one answers, as jq prints its results
    /// before it refuses.
    ///
    /// Only JSON answers: jq's limit is its JSON parser's, and a format jq does not read has no
    /// verdict to follow. JSON caches the verdict on its index, so asking again is free.
    #[doc(hidden)]
    fn jq_document_depth_fault(&self) -> Option<&str> {
        None
    }

    /// jq mode's owned value of the container this cursor stands on, read in one pass over its
    /// own text when that text is plain RFC 8259 JSON, or `None` for the caller's walk to build
    /// (#6125). The value is the one the walk builds. A format whose text is not JSON answers
    /// `None`, as does JSON for a scalar, an empty `{}`/`[]` (nothing to save), a leniency, a repeated
    /// key or deep nesting; the caller then walks, so a declined container costs a failed attempt
    /// that stops at the offending token.
    fn plain_owned_jq(&self) -> Option<OwnedValue> {
        None
    }

    /// jq mode's transposed [`OwnedValue`] of the array this cursor stands on, streamed straight
    /// into column vectors in one pass over plain RFC 8259 JSON, or `None` for the caller's
    /// general route to decide (#8362).
    fn plain_transpose_jq(&self) -> Option<OwnedValue> {
        None
    }

    /// Whether one scan of this node's text certifies it well formed, so that
    /// [`validate_cursor`](super::eval_generic::validate_cursor) started `depth` levels down would
    /// accept it (#6199, #3909): no malformed member or delimiter, no scalar that fails to decode,
    /// no repeated key, nesting within the ceiling counted from `depth`. `false` is "not told",
    /// not "refused": the caller walks. A format whose text is not canonical JSON answers `false`.
    fn certified_well_formed(&self, _depth: usize) -> bool {
        false
    }

    /// The parent *within the document*: [`parent`](Self::parent), except
    /// that a document root has none. JSON has a single root; YAML's
    /// [`parent`](Self::parent) of a document root is the document stream,
    /// which is not a node the query language can stand on (#2416 phase 3).
    fn document_parent(&self) -> Option<Self> {
        self.parent()
    }

    /// Whether two cursors stand on the same node. The default compares text
    /// positions, which every distinct node has its own of; a format whose
    /// cursor carries a tree position overrides this with the exact test.
    fn same_node(&self, other: &Self) -> bool {
        self.text_position() == other.text_position()
    }

    /// Whether `self` is a key-wrapper node whose sole child is `node` (YAML flow-collection keys
    /// such as `{? {q: 1}: x}` and `{? [1]: x}`; #8585).
    #[inline]
    fn is_key_wrapper_of(&self, _node: &Self) -> bool {
        false
    }

    /// A `'static` handle naming this node within its document: O(1) both
    /// ways, stable for the life of the index, and equal for two cursors of
    /// one document exactly when [`same_node`](Self::same_node) holds
    /// (#2072).
    ///
    /// Both indexed formats answer with the cursor's own
    /// balanced-parentheses position, because that *is* the whole of their
    /// cursor identity: a `JsonCursor`/`YamlCursor` is `(text, index,
    /// bp_pos)`, and the first two name the *document*, which
    /// [`document_token`](Self::document_token) fingerprints instead. Two
    /// consequences worth stating, since both looked at first like they
    /// might need packing into the `usize` and neither does: a YAML stream's
    /// documents share one BP vector, so a node of document 0 and a node of
    /// document 1 can never collide; and a YAML alias has its own opening
    /// position, distinct from the anchor it resolves to, so an id captured
    /// at `*x` re-resolves to `*x` rather than to `&x`.
    ///
    /// A handle is only meaningful against the document it came from. Store
    /// it with [`document_token`](Self::document_token) wherever an
    /// unrelated document could later read it back.
    fn node_id(&self) -> usize;

    /// The cursor for `id` in *this cursor's* document, or `None` if `id`
    /// does not name a node there -- out of range, or a position that is not
    /// a node's opening parenthesis (#2072).
    ///
    /// `self` contributes only the document: any cursor of that document
    /// answers identically, whatever node it happens to stand on. The
    /// contract is `c.at_node_id(c.node_id())` == `Some(c')` with
    /// `c'.same_node(&c)`, for every cursor `c`.
    fn at_node_id(&self, id: usize) -> Option<Self>;

    /// A fingerprint of the document this cursor belongs to, so a
    /// [`node_id`](Self::node_id) captured from one document is never
    /// applied to another (#2072): the reindex bridge
    /// (`eval::eval_path_context_pipe_owned`) and `--eval-all` both build
    /// throwaway documents, whose BP positions mean something else entirely
    /// while remaining perfectly in range.
    ///
    /// Two cursors of one document agree; two documents that are both alive
    /// disagree with overwhelming probability.
    ///
    /// **Not a security boundary.** It is derived from the index's address
    /// and its BP bit length, so an index that is dropped and another
    /// allocated in its place can reuse an address, and a caller that
    /// fabricates a token defeats the check outright. It exists to catch the
    /// accidental cross-document reuse the reindex bridge makes easy, and a
    /// mismatch is always recoverable -- the caller falls back to the value
    /// it already holds, never to an unsound answer.
    fn document_token(&self) -> usize;

    /// The closing position of this node's subtree in the
    /// [`node_id`](Self::node_id) numbering, so a node `n` lies strictly
    /// inside it exactly when `self.node_id() < n < end` (#3179). `None`
    /// where the format cannot say cheaply; a caller then treats the subtree
    /// as containing nothing.
    fn subtree_end(&self) -> Option<usize> {
        None // patchcov: coverage tolerate-line reason="unreachable: every implementor overrides this (JSON since #3179, YAML since #2784), so the default is only what a future format without one would answer"
    }

    /// The height of this node's subtree in the [`first_child`](Self::first_child)/
    /// [`next_sibling`](Self::next_sibling) tree, capped at `cap` (#8345): `0` for a leaf
    /// (a node with no children), else one more than the tallest child. `None` where the
    /// format cannot answer cheaply (or the node's subtree is unclosed); the caller falls
    /// back to walking children.
    fn subtree_height(&self, _cap: usize) -> Option<usize> {
        None // patchcov: coverage tolerate-line reason="unreachable: every implementor overrides this (JSON and YAML, #8345), so the default is only what a future format without a BP tree would answer"
    }

    /// Check if this cursor points to a container (array or object) **with
    /// children**.
    ///
    /// The JSON cursor answers this from the BP tree alone, so an empty
    /// `{}`/`[]` -- which has no children -- is `false`. Code that needs
    /// "is this an array or object" (a value's identity, say) must not gate
    /// on it; it is a cheap "is there a subtree to walk" test (#3180).
    fn is_container(&self) -> bool;

    /// Get the byte position in the source text.
    fn text_position(&self) -> Option<usize>;

    /// The raw source text of the document this cursor navigates.
    ///
    /// `EvalError::malformed_json_text`'s callers re-validate a document to
    /// name its fault precisely, and the source text is the only thing the
    /// validator needs (#3035) -- one definition, checked everywhere, the
    /// same way `malformed_delimiter_error` inherits the shared
    /// classification through a single site.
    fn doc_text(&self) -> &[u8];

    /// Whether this cursor's document may hold presentation that a copied node carries and its
    /// value does not (ADR-0030 P2, #5429). `true` unless the format can tell: a false answer
    /// keeps the node's handle off a built value, so it must never be wrong.
    #[inline]
    fn may_hold_presentation(&self) -> bool {
        true
    }

    /// Whether this cursor's whole document may hold presentation that a copied node carries and
    /// its value does not (ADR-0030 P2, #5429): [`may_hold_presentation`](Self::may_hold_presentation)
    /// for every node at once. `true` unless the format can tell, and never wrongly `false`.
    #[inline]
    fn document_may_hold_presentation(&self) -> bool {
        true
    }

    /// Whether this format has delimiter checks to run at all (#2640).
    ///
    /// `true` for a format that overrides any of
    /// [`preceding_delimiter_ok`](Self::preceding_delimiter_ok),
    /// [`container_gap_ok`](Self::container_gap_ok),
    /// [`trailing_element_gap_ok`](Self::trailing_element_gap_ok) or
    /// [`following_colon_ok`](Self::following_colon_ok) -- JSON, whose
    /// semi-index treats `:` and `,` as interchangeable gap bytes. `false`
    /// for a format whose parser validates delimiters itself, where every
    /// one of those is the `true`-returning default.
    ///
    /// The helpers that feed a check ([`element_gap_ok`](Self::element_gap_ok),
    /// [`value_delimiter_ok`], the free [`trailing_element_gap_ok`]) return
    /// `true` at once when it is `false`, instead of first resolving a position
    /// or decoding a value that only the check would have read. That resolve is
    /// not free: YAML's touches a shared sequential cursor, and skipping it
    /// saves 13-32% of the instructions of a scalar-sequence walk and 9-14%
    /// of those of a record sort (#2640). [`key_delimiter_ok`] needs no
    /// guard: it reads the key's `text_start`, which is the trait default
    /// `None` for YAML.
    ///
    /// The default is `true`, so a new format keeps checking until it opts
    /// out. A format that sets it `false` must leave every check above at its
    /// default; `yaml::light`'s `yaml_has_no_delimiter_checks_2640` pins that
    /// for YAML.
    const HAS_DELIMITER_CHECKS: bool = true;

    /// Whether an object of this format can be converted member by member, picking the members a
    /// caller reads and leaving the others undecoded (#5519): the object's own frame (each key, the
    /// delimiters between members, the tail) is checked as the whole conversion checks it, and
    /// only a wanted member's value is walked.
    ///
    /// `false` by default, so a new format keeps the whole conversion until it opts in. JSON does:
    /// its members are what the semi-index delimits. YAML does not: a mapping's members are not
    /// what `as_object_rendered` lists (merge keys, aliases, tags), so a projection could answer a
    /// different set of members than the whole conversion. Pinned by
    /// `json_projects_object_members_5519`.
    const PROJECTS_MEMBERS: bool = false;

    /// Whether a cursor walk that already holds a member's value (a
    /// [`DocumentField`] is built with one) hands it to the member's own walk
    /// instead of resolving it again from the member's cursor (#2664).
    ///
    /// `false` by default, so JSON's walks are untouched: resolving a JSON
    /// value is a token classification, and carrying the value into the
    /// callee costs it an argument. `true` for YAML, where the resolve decodes
    /// the node and the walk was doing it twice per member -- the difference
    /// between the shared walk costing 26-40% and 2-5% more than the
    /// hand-written one it replaced on a 10 MB `--slurp`.
    const REUSE_FIELD_VALUE: bool = false;

    /// Whether a sequence's elements, and a mapping's members, are exactly the
    /// chain [`next_element`](Self::next_element) walks from the first, so that
    /// a scan for one can resume from one an earlier scan already reached
    /// (#3702, #3839). For a mapping that chain alternates key node, value
    /// node, key node, ...: a key's `next_element` is its value, a value's is
    /// the next key, and a value's [`prev_sibling`](Self::prev_sibling) is its
    /// key. `eval_generic::cursor_slot` finds an element's index
    /// by scanning its parent's elements from the first, `O(index)`; a pipe
    /// that reads `key`/`path` at every element of one array was `O(n^2)` in
    /// the length of that array before it could resume.
    ///
    /// The default is `false`: a format whose element cursor is not the plain
    /// sibling of the previous one keeps the scan from the start. YAML's
    /// block-sequence items are wrapper nodes that `uncons_cursor` unwraps (and
    /// resolves through a bare `-`), so its [`next_element`](Self::next_element)
    /// steps from the item's `-` node and applies the same unwrapping (#2784);
    /// it must yield exactly the elements `uncons_cursor` does, which
    /// `yaml::light`'s `next_element_walks_the_element_and_member_chains_2784`
    /// pins. A format that sets it must also have [`at_node_id`](Self::at_node_id) of
    /// a parent's [`node_id`](Self::node_id) answer that parent's
    /// [`document_parent`](Self::document_parent) -- the scan answers an
    /// element's parent from a remembered id rather than climbing -- and node
    /// ids that follow document order.
    const RESUMABLE_ELEMENT_SCAN: bool = false;

    /// This node's depth in the tree (the root is 1): a format that sets
    /// [`RESUMABLE_ELEMENT_SCAN`] should answer it (and
    /// [`subtree_end`](Self::subtree_end)), or skipping fan-outs fall back to
    /// the parent lookup. A direct child of a node at depth `d`
    /// is at depth `d + 1` (its [`element_depth`](Self::element_depth)), and
    /// lies strictly between that node's own id and its
    /// [`subtree_end`](Self::subtree_end). Both are `O(1)` for the
    /// balanced-parentheses formats, where finding a node's *parent* is a
    /// backward scan, so the scan for an element's slot uses them to recognise
    /// a direct child of a parent it remembers without asking for its parent
    /// (#3846). `None` (the default) for a format that cannot say.
    ///
    /// [`RESUMABLE_ELEMENT_SCAN`]: Self::RESUMABLE_ELEMENT_SCAN
    fn tree_depth(&self) -> Option<usize> {
        None
    }

    /// The depth at which this node counts as an *element* of its parent, for
    /// the test "is this a direct child of a node at depth `d`" (#3846): a
    /// node is one exactly when its `element_depth` is `d + 1` and it lies
    /// strictly inside that node's [`subtree_end`](Self::subtree_end).
    ///
    /// The default is [`tree_depth`](Self::tree_depth), right for a format
    /// whose elements are the parent's direct children in the tree. A format
    /// that wraps an element in a node of its own (YAML's block-sequence
    /// `- ` entry) answers the wrapper's depth, since the wrapper is the
    /// parent's direct child. An implementor must never answer a depth
    /// *smaller* than the node's true one except to step over such a wrapper
    /// (a smaller depth lets a deeper descendant pass for a child and returns
    /// the wrong parent, with no fallback); a larger one only makes the test
    /// miss, and the caller then asks for the parent. Only the parent's depth
    /// is `tree_depth`.
    fn element_depth(&self) -> Option<usize> {
        self.tree_depth()
    }

    /// The element after this one, when [`RESUMABLE_ELEMENT_SCAN`] holds and
    /// this cursor is an element of a sequence or a key or value node of a
    /// mapping; `None` at the last element (and for every format that does not
    /// resume).
    ///
    /// [`RESUMABLE_ELEMENT_SCAN`]: Self::RESUMABLE_ELEMENT_SCAN
    fn next_element(&self) -> Option<Self> {
        None
    }

    /// Whether [`prev_element`](Self::prev_element) answers, so the slot scan
    /// can step back from the element it remembers to one just before it
    /// (#4101). The default is `false`: a format without it (YAML) keeps the
    /// scan from the first element and never pays for the attempt. Only
    /// meaningful with [`RESUMABLE_ELEMENT_SCAN`](Self::RESUMABLE_ELEMENT_SCAN).
    const STEPS_BACK: bool = false;

    /// The element before this one: [`next_element`](Self::next_element) run
    /// backwards, `None` at the first element (#4101). Consulted only when
    /// [`STEPS_BACK`](Self::STEPS_BACK) holds, and it must then undo
    /// `next_element` exactly: `c.next_element().and_then(|n| n.prev_element())`
    /// is `c`.
    fn prev_element(&self) -> Option<Self> {
        None
    }

    /// Whether this node, already known to sit at `text_pos`, is preceded
    /// by the delimiter its position in the document requires: nothing if
    /// `expected` is `None` (a container's first child), otherwise exactly
    /// one byte matching `expected` (`,` before a later array element or
    /// object key, `:` before an object field's value) — #1677, extending
    /// #1643's CLI-only check (`jq_runner/json_printer.rs`'s `print_json`) into the
    /// evaluator itself, so `.[]`/`length`/`keys`/`add`/`to_entries`/plain
    /// field access all raise on a malformed delimiter too, not just a
    /// filter that re-serializes the container whole.
    ///
    /// `text_pos` is never re-derived here -- it must be a position the
    /// caller already resolved (this cursor's own `text_position()`, or a
    /// value it already decoded, e.g. [`DocumentValue::text_start`]) --
    /// because a second `text_position()` call on a hot walk is a real
    /// cost, not a formality (see that method's own rank/select doc
    /// comment). Mirrors the `known_text_pos` reuse `#1643` already
    /// established for the CLI printer.
    ///
    /// The default answers `true` unconditionally: every format but JSON
    /// validates delimiters while parsing, so this costs them nothing.
    fn preceding_delimiter_ok(&self, text_pos: usize, expected: Option<u8>) -> bool {
        let _ = (text_pos, expected);
        true
    }

    /// [`preceding_delimiter_ok`](Self::preceding_delimiter_ok), resolving
    /// `expected` from `is_first` (`None` for a container's first child,
    /// `Some(b',')` otherwise) and skipping the check entirely when this
    /// cursor has no `text_position()` -- the #1677 array-element gap check,
    /// as one definition shared by every caller that walks elements one at
    /// a time, instead of each re-deriving `expected`/the `None`-position
    /// skip itself (#1597 code review: `DocumentElements::collect_cursors_checked`
    /// below and `eval_generic::each_lazy_array_iterate_sink` had drifted
    /// into two independent copies of this exact check before this
    /// extraction).
    fn element_gap_ok(&self, is_first: bool) -> bool {
        if !Self::HAS_DELIMITER_CHECKS {
            return true;
        }
        match self.text_position() {
            Some(pos) => self.element_gap_ok_at(pos, is_first),
            None => true,
        }
    }

    /// [`element_gap_ok`](Self::element_gap_ok), for a caller that has
    /// already resolved this cursor's own `text_position()` and still needs
    /// it afterwards.
    ///
    /// `crate::json::light`'s `stream_json_pretty` is the one such caller
    /// (#1803): it reuses the same `pos` for `value_at(pos)` and
    /// `scalar_end_pos(pos, ..)` immediately below the check, so routing it
    /// through `element_gap_ok` -- which resolves the position internally
    /// and hands back only a `bool` -- would cost a second
    /// `text_position()` per element, exactly what
    /// [`preceding_delimiter_ok`](Self::preceding_delimiter_ok)'s own doc
    /// comment says not to pay. Splitting the check here rather than leaving
    /// that site with a fifth inline copy keeps the `is_first` ->
    /// `Option<b','>` mapping at **one** definition, which is the whole
    /// point of #1597's original extraction and of #1803's follow-through.
    fn element_gap_ok_at(&self, text_pos: usize, is_first: bool) -> bool {
        self.preceding_delimiter_ok(text_pos, if is_first { None } else { Some(b',') })
    }

    /// The error to raise when [`preceding_delimiter_ok`](Self::preceding_delimiter_ok)
    /// answers `false`.
    ///
    /// The default is unreachable for every format shipped today, same as
    /// [`DocumentFields::malformed_member_error`] -- it exists to keep a
    /// future format honest rather than to be seen.
    fn malformed_delimiter_error(&self) -> EvalError {
        // #2286: decode_failure, not new -- matches JsonCursor's own
        // override, so a future format inheriting this default doesn't
        // reintroduce the "? wrongly suppresses a parse-time-equivalent
        // error" gap that fix closed.
        EvalError::decode_failure("Invalid document text: malformed delimiter")
    }

    /// Whether an array/object cursor whose child walk produced **zero**
    /// real children is genuinely empty (`[]`, `{}`) rather than a stray
    /// `,` with no real child at all (`[,]`, `{,}`) -- #2211.
    ///
    /// [`preceding_delimiter_ok`](Self::preceding_delimiter_ok) (#1677) only
    /// ever runs *against a real child* -- it has nothing to check when the
    /// walk yields no children at all, which is exactly the gap
    /// `crate::json::light`'s own `empty_container_gap_ok`/`trailing_gap_ok`
    /// pair closed for the CLI's cursor-native writers (#1676) and this
    /// closes for `crate::jq::eval_generic::to_owned_cursor_at_depth` (a
    /// private function, not linkable here) -- and
    /// therefore every filter that falls to `eval_single`'s wildcard bridge
    /// rather than one of that evaluator's natively-matched shapes, e.g.
    /// `if`/arithmetic/function calls -- reached via `evaluate_bytes_lazy`
    /// when this was written, and via `evaluate_bytes_streaming`'s own
    /// fallback since #2103 retired that route) -- the one materializing
    /// conversion that still
    /// silently accepted `[,]` as `[]` because it held a per-child cursor at
    /// every point except the empty case, where there is no child cursor to
    /// hold.
    ///
    /// `close_char` is the container's own closing delimiter (`]` for an
    /// array, `}` for an object); the caller already knows which arm it is
    /// in, so unlike `empty_container_gap_ok` (whose callers don't) there is
    /// no need to derive it from the container's own raw span here.
    ///
    /// The default answers `true` unconditionally, same reasoning as
    /// [`preceding_delimiter_ok`](Self::preceding_delimiter_ok): every format
    /// but JSON validates this while parsing.
    fn container_gap_ok(&self, close_char: u8) -> bool {
        let _ = close_char;
        true
    }

    /// Whether nothing but whitespace separates `gap_start` (a container's
    /// *last real child's* own already-resolved span end, via
    /// [`DocumentValue::scalar_text_end`]) from `close_char` (`]`/`}`) --
    /// #2243, the sibling of [`container_gap_ok`](Self::container_gap_ok)
    /// for a container whose child walk produced at least one real child.
    ///
    /// `container_gap_ok` only ever fires when the walk produced **zero**
    /// children (`[,]`, `{,}`) -- it has nothing to compare a *trailing*
    /// stray comma after a genuine last child (`[1,]`, `{"a":1,}`) against,
    /// since it derives the gap from its own `text_position()` (the
    /// container's *opening* delimiter), not the last child's end. This
    /// closes that gap the same way `crate::json::light`'s own
    /// `trailing_gap_ok` already does for the CLI's cursor-native writers
    /// (#1676) -- one gap-scanning primitive, this one more entry point
    /// shaped for what `eval_generic::to_owned_cursor_at_depth` already has
    /// in hand (a resolved last-child cursor and its own decoded value).
    ///
    /// Called on the *last child's* cursor, not the container's -- unlike
    /// `container_gap_ok`, the gap start here is a value the caller already
    /// resolved (never re-derivable from `self` alone the way an empty
    /// container's own opening position is), so `self` only needs to expose
    /// whatever the underlying format needs to scan forward from it (JSON:
    /// the shared source buffer).
    ///
    /// The default answers `true` unconditionally, same reasoning as
    /// [`container_gap_ok`](Self::container_gap_ok): every format but JSON
    /// validates this while parsing. Provably unreachable for every format
    /// shipped today, not just trivially correct for them: this method's one
    /// caller only reaches it once `scalar_text_end` or
    /// [`container_text_end`](Self::container_text_end) has already answered
    /// `Some`, and JSON is the only format whose either ever does
    /// -- and JSON overrides this method too, so its own default body never
    /// runs either. A format that overrides one of those two must override
    /// this method too. Kept so this default exists to keep a future non-JSON,
    /// non-parse-validating format honest rather than to be exercised by
    /// anything shipped today (same reasoning as
    /// [`malformed_delimiter_error`](Self::malformed_delimiter_error)'s own
    /// default).
    fn trailing_element_gap_ok(&self, gap_start: usize, close_char: u8) -> bool {
        let _ = (gap_start, close_char);
        true
    }

    /// #5654: whether the number at `text_pos` has a byte glued to it that is not a jq token
    /// boundary (`2@`, `0x1`). Its span then runs through the junk, so the value decodes to an
    /// error with no end to check a trailing gap from; the last child's check asks this instead.
    /// Only JSON overrides it.
    fn number_glued_junk(&self, text_pos: usize) -> bool {
        let _ = text_pos;
        false
    }

    /// The integer this element is, when its text at `text_pos` (its own `text_position()`) is a
    /// plain one: an optional `-`, then `0` or a digit run of at most 18 digits starting with a
    /// non-zero digit, and the end of the token (#5683). `None` for everything else (a fraction,
    /// an exponent, `-0`, a longer run, a token that goes on), so a caller that takes the integer
    /// reads the same number the general decode would, without building its owned value.
    ///
    /// The default is `None`: only a format whose numbers are bare text answers.
    fn plain_int_at(&self, text_pos: usize) -> Option<i64> {
        let _ = text_pos;
        None
    }

    /// Where this container ends, one past its closing bracket (#5654): the gap start for the
    /// trailing check after a container that is its parent's last child, which
    /// [`DocumentValue::scalar_text_end`] cannot answer.
    ///
    /// A scan of the container, so it is asked of a parent's last child only. The default is
    /// `None`, "can't determine, skip", for the formats that validate while parsing.
    fn container_text_end(&self) -> Option<usize> {
        None
    }

    /// Whether the value immediately following this key (at `key_end`, the
    /// key's own already-known span end) is preceded by exactly one `:`
    /// (#1677) -- the forward-scan twin of
    /// [`preceding_delimiter_ok`](Self::preceding_delimiter_ok), for a
    /// caller that holds only a key and has not resolved its value's
    /// cursor at all (`census`/`checked_len`/[`DistinctKeyCursors`]'s
    /// key-only walk).
    ///
    /// Scanning forward from a position already in hand costs nothing
    /// beyond the gap itself; resolving the value's own `text_position()`
    /// purely to run the backward check instead measured a real, avoidable
    /// per-field cost (see [`crate::json::light::following_gap_ok`]'s own
    /// doc comment for the number). The default answers `true`
    /// unconditionally, same reasoning as `preceding_delimiter_ok`.
    fn following_colon_ok(&self, key_end: usize) -> bool {
        let _ = key_end;
        true
    }

    /// Get the 1-based line number of this node's position.
    ///
    /// Returns 0 if position information is not available. "Not available"
    /// specifically means this cursor's evaluator has no source position to
    /// give — either the value was computed (arithmetic, string
    /// interpolation, object/array construction) rather than navigated to,
    /// or evaluation is on the `OwnedValue`/full-evaluator path
    /// (`src/jq/eval.rs`), which never carries a cursor at all. It does
    /// *not* mean position tracking is broken: ordinary navigation
    /// (`.foo`, `.[]`, `select(...)`, chained field/index access) on the
    /// generic cursor evaluator (`src/jq/eval_generic.rs`) forwards the
    /// cursor and resolves a real line (#532).
    fn line(&self) -> usize {
        0
    }

    /// Get the 1-based column number of this node's position.
    ///
    /// See [`line`](Self::line) — same "not available" contract, same
    /// caveats about when it does and doesn't apply.
    fn column(&self) -> usize {
        0
    }

    /// Get the 0-indexed document position in a multi-document stream.
    ///
    /// Returns 0 for single-document files or the first document.
    /// Returns None if document index tracking is not available.
    fn document_index(&self) -> Option<usize> {
        None
    }

    /// Get the YAML anchor name at this node, if any.
    ///
    /// Returns `None` when the node has no anchor, and for formats without
    /// an anchor concept (JSON). Only YAML cursors override this.
    fn anchor(&self) -> Option<&str> {
        None
    }

    /// Get the name of the anchor this node is an *alias* to, if it is one
    /// (`*name` yields `Some("name")`, without the `*`).
    ///
    /// The dual of [`anchor`](Self::anchor): a node is at most one of the
    /// two, and both return `None` for formats without an alias concept
    /// (JSON). Only YAML cursors override this. Needed by the write path
    /// (issue #763) — unlike the value accessors, which resolve *through*
    /// an alias to its target, re-emitting `*name` requires knowing the
    /// node is an alias before that resolution happens.
    fn alias(&self) -> Option<&str> {
        None
    }

    /// Whether this node is itself an alias (`*name`), without resolving
    /// through it.
    ///
    /// `false` for formats with no alias concept (JSON), where this
    /// monomorphizes to a constant and costs nothing. Only YAML cursors
    /// override this, with an O(1) index check rather than [`alias`](Self::alias)'s
    /// name lookup — a caller that only needs the yes/no answer (not the
    /// name) should prefer this.
    ///
    /// Needed by a subtree walk that must not re-descend into an alias
    /// target (#1804): a document shaped as a chain of anchors each
    /// referencing the previous one twice (`aN: &aN [*a(N-1), *a(N-1)]`)
    /// makes an unconditional per-child walk cost O(2^N) — the walk itself
    /// is what fans out, not any per-node work, so the only fix is to stop
    /// before recursing into an alias at all.
    fn is_alias(&self) -> bool {
        false
    }

    /// The node this alias stands for, with a chain of aliases followed to its end, or `None` for a node that
    /// is no alias and for a dangling one (#7204). A leaf read through an alias is spelled as its anchor's node
    /// is, which is what yq's encoders print for it.
    fn alias_target_cursor(&self) -> Option<Self> {
        None
    }

    /// Whether this cursor stands on a document's own content node -- a
    /// direct child of the document stream, the node the parser keys a
    /// document's own head/foot comments on (#2795 PR B).
    ///
    /// `false` for formats with no document-stream concept (JSON), where it
    /// monomorphizes away entirely. Only YAML cursors override this.
    ///
    /// Needed to reproduce real yq's own root-vs-navigated distinction for a
    /// bare scalar result's standalone comments: `. ` on `# h\n42\n` keeps
    /// `# h` (this cursor *is* the document's content node), but `.a` on
    /// `# h\na: 1\n` and `.items[0]` on `items:\n  # h\n  - 1\n` both drop it
    /// (navigated away from that node) -- live-verified against pinned yq
    /// v4.53.3. A navigated-to *container* keeps its own head/foot
    /// regardless (`.items[0]` on a mapping item does print `# h`), which is
    /// why this only needs consulting where a bare scalar result's own
    /// metadata gets cleared, not generally.
    fn is_document_content(&self) -> bool {
        false
    }

    /// Whether this cursor is the content node of the first document (#5416): the one whose
    /// leading comments yq reads as a header and, when it colors, prints apart from the
    /// document. `false` for formats with no such header.
    fn is_first_document_content(&self) -> bool {
        false
    }

    /// Whether this cursor's document was read with no header set aside, as after a byte-order
    /// mark (#7089). `false` for formats with no such mode.
    fn follows_byte_order_mark(&self) -> bool {
        false
    }

    /// Whether this cursor is an element of a sequence in a document that holds comments, whose
    /// head and foot comments [`Self::stream_yaml_as_document`] writes for a container (#8498).
    /// `false` for formats with no comments.
    fn is_sequence_item_with_comments(&self) -> bool {
        false
    }

    /// A scalar node written as itself -- anchor, tag, quoting or block style and line comment, with
    /// the document's header and head comments above a document's own content (#8662). `None` for a
    /// format with no YAML writer, and for a scalar that does not decode.
    fn yaml_scalar_node_text(&self, _indent: IndentSpec) -> Option<String> {
        None
    }

    /// The comment lines above a value written below its key or dash (`a:` / `  # h` / `  x`), `#`
    /// and all, an empty entry for a blank line between two of them: yq's head comment of that node
    /// (#8694), beyond what [`Self::head_comment_raw`] returns. Empty for formats with no comments.
    fn head_comment_above_deferred_value(&self) -> Vec<String> {
        Vec::new()
    }

    /// Whether the document holds a comment anywhere -- a line, head or foot comment, or a
    /// header line yq reads as one -- so a writer that would look for comments node by node can
    /// skip the walk on a document without any (#6922). `false` for formats with no comments.
    fn document_has_comments(&self) -> bool {
        false
    }

    /// The first document's leading block (the comment, blank and `---` lines before its content)
    /// as yq's properties encoder prints it ahead of the first property: verbatim, without its
    /// `---` lines (#6922). `None` for any cursor but the first document's content, and for
    /// formats with no such header.
    fn props_leading_content(&self) -> Option<String> {
        None
    }

    /// The first document's leading block as yq's XML encoder reads it: verbatim, a `---` line as
    /// yq's own `$yqDocSeparator$` (#7117). `None` as [`props_leading_content`](Self::props_leading_content).
    fn yq_leading_content(&self) -> Option<String> {
        None
    }

    /// Whether this node's text is a transcode of a format whose nodes carry no style (#7031): the
    /// YAML a `-p props` run reads a properties file as. [`style`](Self::style) still reads the
    /// text (a quoted `"2001-12-14"` must stay a string), but the style yq reports and a writer
    /// keeps is none: yq's encoder picks the quoting at print time.
    fn style_less(&self) -> bool {
        false
    }

    /// This node's head comment as yq's properties encoder reads it (#6922, #7034): one entry per
    /// line, `#` and all, with the comment after a bare `-` the node is the first child of, an empty
    /// entry for the blank lines between that and its own block, an empty last entry for the line
    /// break blank lines leave under the block, and nothing for a block the first document's header
    /// holds (printed with the header). [`head_comment_raw`](Self::head_comment_raw) for formats
    /// without those shapes.
    fn head_comment_yq_raw(&self) -> Vec<String> {
        self.head_comment_raw()
    }

    /// Whether this cursor's *document* declares any `*name` alias at all.
    ///
    /// A whole-document property, not a property of this node, and O(1) --
    /// `YamlIndex::has_aliases` is an emptiness check on an already-built
    /// map. `false` for formats with no alias concept (JSON), where it
    /// monomorphizes away entirely.
    ///
    /// Needed by any builtin that *reorders, selects or drops* a document's
    /// own nodes while keeping them cursor-backed (#1687: `sort`, `sort_by`,
    /// `unique`, `unique_by`, `reverse`, `min`, `max`, `min_by`, `max_by`).
    /// Re-emitting `&anchor`/`*alias` marks is only sound while every alias
    /// still follows a declaration of the same name holding an equal value;
    /// moving nodes around can break that, and `reverse` on `- &x {p: 1}` /
    /// `- *x` demonstrably does -- it yields `- *x` / `- &x {p: 1}`, a
    /// forward reference real yq rejects with `unknown anchor 'x'
    /// referenced`. `enforce_anchor_soundness` (`yq_runner.rs`) prevents
    /// exactly that on the DOM path, but no per-operation equivalent exists
    /// for these cursor-streaming builtins -- rather than building one for
    /// every stage that could invalidate an alias, those builtins consult
    /// this instead and hand an alias-bearing document to the DOM path
    /// unconditionally, rather than emitting YAML succinctly could not read
    /// back.
    ///
    /// Gating on aliases rather than anchors is deliberate: an unreferenced
    /// `&x` is valid YAML wherever it lands, so a document with anchors but
    /// no aliases can be reordered freely.
    fn document_has_aliases(&self) -> bool {
        false
    }

    /// Whether the document has an anchor, and so may have an alias.
    fn document_has_anchors(&self) -> bool {
        false
    }

    /// Whether this cursor's *document* has any standalone head/foot
    /// comment at all.
    ///
    /// A whole-document property, not a property of this node, and O(1) --
    /// `YamlIndex::has_standalone_comments` is an emptiness check on an
    /// already-built map, mirroring [`Self::document_has_aliases`]'s own
    /// shape. `false` for formats with no standalone-comment concept
    /// (JSON), where it monomorphizes away entirely.
    ///
    /// Lets a DOM materializer skip a per-node comment lookup on a document
    /// that has none at all (#2795 PR B review): the streaming route
    /// already gates its own per-node head/foot reads on this exact check
    /// (`write_head_comments_at`/`write_foot_comments_at`,
    /// `src/yaml/light.rs`) after measuring a real regression from paying
    /// two `BTreeMap` probes per node on comment-free input; the DOM route
    /// (`to_owned_with_comments_at_depth`, `src/jq/eval_generic.rs`) reads
    /// the same two maps per node with no equivalent short-circuit.
    fn document_has_standalone_comments(&self) -> bool {
        false
    }

    /// Get the explicit YAML tag at this node, if any (e.g. `"!!str"`).
    ///
    /// Returns `None` when the node has no explicit tag, and for formats
    /// without a tag concept (JSON). Only YAML cursors override this —
    /// tag lookup is keyed by byte position, which only a cursor carries;
    /// a bare [`DocumentValue`] has already lost it (#747).
    fn explicit_tag(&self) -> Option<&str> {
        None
    }

    /// The text before this node's document content when it holds an explicit `---`
    /// marker on a line of its own -- the comments, blank lines and the marker itself,
    /// verbatim, ending in a line break -- else `None` (#4086). Only meaningful for a
    /// document's own content node; yq re-prints it before the first document of a
    /// file on any write, where the DOM writer used to drop the marker.
    ///
    /// The comments after the marker are part of it, so no node's head comment holds
    /// them (#7240).
    fn document_preamble(&self) -> Option<&str> {
        None
    }

    /// Whether printing this node writes a header that starts with the file's `---` line:
    /// the first document's content, in a file that begins with that marker (#9238). Unlike
    /// [`document_preamble`](Self::document_preamble), content on the marker's own line counts.
    fn prints_header_marker(&self) -> bool {
        false
    }

    /// The source text of this node when it is a plain (unquoted, single-line) scalar --
    /// `""` for an empty value -- so the DOM writer can print back the spelling a value
    /// resolved from (`~`, `True`, `0x1F`, #3028). `None` for anything else, and for
    /// formats without plain scalars (JSON).
    ///
    /// `value` is this cursor's own decoded value, which the caller already holds, so
    /// the YAML cursor need not decode it again (the DOM walk asks every scalar leaf).
    fn plain_scalar_source<'v>(&'v self, _value: &'v Self::Value) -> Option<Cow<'v, str>> {
        None
    }

    /// What the reindex bridge carried beside its text for this mapping key, whose decoded text
    /// is `key` (ADR-0034, #6547):
    /// `None` for a cursor of any other document, whose key says itself what it is, and
    /// `Some(None)` for a bridge key that has no note, whose type is not known.
    #[allow(clippy::option_option)] // the two levels are the two facts above
    fn bridged_key_note(&self, _key: &str) -> Option<Option<&super::value::KeyNote>> {
        None
    }

    /// Whether a key of this document can have a note (ADR-0034, #6547) although its text reads as
    /// a string: one with a tag, an alias, or one that the reindex bridge carried a note for. Asked
    /// once per key, so that the keys of a document with none of those cost no more than their text.
    #[inline]
    fn word_keys_may_have_notes(&self) -> bool {
        true
    }

    /// [`bridged_key_note`](Self::bridged_key_note) for a caller that holds this key's own decoded
    /// `value`, which spares a JSON cursor the lookup of its position.
    #[allow(clippy::option_option)] // see `bridged_key_note`
    fn bridged_key_note_of_value(
        &self,
        key: &str,
        _value: &Self::Value,
    ) -> Option<Option<&super::value::KeyNote>> {
        self.bridged_key_note(key)
    }

    /// [`Self::explicit_tag`] for a caller that already knows this node is not an
    /// alias, which spares a YAML cursor the value decode it otherwise pays to find
    /// that out (#4078: the DOM walk asks every node of a document that has a tag).
    fn explicit_tag_of_non_alias(&self) -> Option<&str> {
        self.explicit_tag()
    }

    /// Whether this cursor sits on a non-alias YAML plain scalar whose source text
    /// (after any leading `&anchor` / `!` properties) begins with `<<` (#8740).
    fn is_plain_merge_scalar(&self) -> bool {
        false
    }

    /// Whether this cursor's document is a YAML document that may hold `<<` merge keys (#8740).
    fn may_have_merge_keys(&self) -> bool {
        false
    }

    /// For a YAML mapping holding at least one foldable alias-based `<<: *anchor` (or
    /// `<<: [*a, *b]`) merge key, returns the raw merge layout needed to fold it back on YAML
    /// output (#8721). Returns `None` for non-YAML cursors, non-mappings, and mappings with no
    /// foldable merge key.
    fn mapping_merge_record(&self) -> Option<crate::jq::eval_generic::MappingMergeRecord> {
        None
    }

    /// The structural kind yq's `kind` reports for this node: `"scalar"`, `"seq"`, `"map"`, or
    /// `"alias"` for an unexploded `*name` reference (#4866).
    ///
    /// `None` by default, where the node's value says what it is (an alias is already resolved
    /// away); only a YAML cursor can tell an alias from its target.
    fn kind(&self) -> Option<&'static str> {
        None
    }

    /// Get the YAML style indicator for this node (e.g. `"flow"`, `"double"`).
    ///
    /// Returns `""` (no explicit style) by default; only YAML cursors
    /// override this to report block/flow/quote style from the source text.
    fn style(&self) -> &'static str {
        ""
    }

    /// [`Self::style`] of the node this alias (`*name`) refers to, or `""` when this node is no
    /// alias or its target cannot be found (#5813).
    ///
    /// An alias has no quoting of its own (its text is `*name`), so a key written as one reads
    /// its quoting from the anchor's node: that is where `"true"` says the key is a string.
    fn alias_target_style(&self) -> &'static str {
        ""
    }

    /// Whether this cursor's document is JSON-sourced and should canonicalize
    /// number literals rather than preserve their source spelling (#978,
    /// #1398).
    ///
    /// Returns `false` by default (preserve spelling, #918's YAML behavior
    /// and JSON-cursor evaluation's own long-standing behavior alike). Only
    /// a `YamlCursor` whose index was
    /// [`mark_json_sourced`](crate::yaml::YamlIndex::mark_json_sourced)-
    /// tagged overrides this — real yq's own JSON-input convention is a
    /// JSON-sourced number never keeps its own spelling, computed or not, a
    /// convention YAML's own `!!float`/exponent literal preservation must
    /// not inherit just because JSON parses through the same cursor type.
    fn canonicalize_numbers(&self) -> bool {
        false
    }

    /// Get this node's trailing same-line comment text, with the leading
    /// `#`/space stripped (the `line_comment` jq builtin, issue #710).
    ///
    /// Returns `None` if this node has no trailing comment, or for formats
    /// without comments at all (e.g. JSON) — the "not available" contract
    /// mirrors [`line`](Self::line)/[`column`](Self::column): the builtin
    /// itself maps `None` to `""`, matching real `yq`.
    ///
    /// Owned rather than borrowed: a trait method's `&self` elides to a
    /// lifetime scoped to the borrow at the call site, which for a `Copy`
    /// cursor obtained from e.g. `Option<V::Cursor>::and_then` can be
    /// shorter than the cursor's own internal `'a` — too short to hand back
    /// a `&str` slice of the source text. Comments are rare enough per
    /// document that the allocation only on actual read is not a concern.
    fn line_comment(&self) -> Option<String> {
        None
    }

    /// Get this node's trailing same-line comment, `#` and all, exactly as
    /// it appears in the source (issue #710) — used by the write path
    /// ([`crate::jq::eval_generic::to_owned_with_comments`]) to re-emit it
    /// verbatim. See [`line_comment`](Self::line_comment) for the stripped
    /// getter form the jq builtin uses; the two intentionally differ (this
    /// one keeps the `#`, that one usually doesn't).
    fn line_comment_raw(&self) -> Option<String> {
        None
    }

    /// Get this node's trailing same-line comment, distinguishing "no
    /// comment" (`Ok(None)`) from "comment present but not valid UTF-8"
    /// (`Err(_)`) — unlike [`line_comment`](Self::line_comment), which
    /// silently collapses both to `None` (issue #797).
    ///
    /// Default `Ok(None)`: formats without a comment concept (JSON) never
    /// have an invalid-UTF-8 comment to report. Only YAML cursors override
    /// this.
    fn line_comment_checked(&self) -> Result<Option<String>, core::str::Utf8Error> {
        Ok(None)
    }

    /// This node's trailing same-line comment(s), stripped of each entry's
    /// leading `#`/space, one entry per comment in source order (#1085).
    /// Usually zero or one entry, like [`line_comment`](Self::line_comment);
    /// a mapping key can hold two — a comment floated onto it from an
    /// earlier anchor's deferred value, then its own genuine same-line
    /// comment. Empty for formats without comments at all (JSON), mirroring
    /// [`head_comment`](Self::head_comment)'s "not available" contract.
    fn line_comments(&self) -> Vec<String> {
        Vec::new()
    }

    /// [`line_comments`](Self::line_comments) in the raw form
    /// [`line_comment_raw`](Self::line_comment_raw) uses: each entry keeps its
    /// leading `#`, one entry per comment in source order (#2806). The write
    /// path stores them newline-joined, so a key that holds both a floated and
    /// its own comment keeps both through a write.
    fn line_comments_raw(&self) -> Vec<String> {
        Vec::new()
    }

    /// Get the standalone comment lines directly above this node — its
    /// *head* comment (#798) — stripped of each line's leading `#`/space,
    /// one entry per line in source order. Empty when the node has none, and
    /// for formats without comments at all (e.g. JSON), mirroring
    /// [`line_comment`](Self::line_comment)'s "not available" contract: the
    /// builtin newline-joins these, so empty becomes `""`.
    ///
    /// For a mapping entry these belong to the *key* node, not the value —
    /// real yq answers `.b | key | head_comment` and gives `""` for
    /// `.b | head_comment`. A sequence item owns its own directly.
    ///
    /// Owned rather than borrowed for the same reason
    /// [`line_comment`](Self::line_comment) is: a `Copy` cursor obtained
    /// from `Option<V::Cursor>::and_then` has a borrow too short to hand
    /// back slices of the source text.
    fn head_comment(&self) -> Vec<String> {
        Vec::new()
    }

    /// The standalone comment lines directly below this node — its *foot*
    /// comment (#798). See [`head_comment`](Self::head_comment).
    fn foot_comment(&self) -> Vec<String> {
        Vec::new()
    }

    /// This node's standalone head comment lines, `#` and all, exactly as
    /// they appear in the source (#798 PR2) — the raw counterpart of
    /// [`head_comment`](Self::head_comment), used by the write path
    /// ([`crate::jq::eval_generic::to_owned_with_comments`]) to re-emit them
    /// verbatim. See [`line_comment_raw`](Self::line_comment_raw) for why
    /// the raw and stripped forms intentionally differ, and
    /// [`head_comment`](Self::head_comment) for the key-vs-value attribution
    /// rule on a mapping entry.
    fn head_comment_raw(&self) -> Vec<String> {
        Vec::new()
    }

    /// This node's standalone foot comment lines, `#` and all, exactly as
    /// they appear in the source (#798 PR2). See
    /// [`head_comment_raw`](Self::head_comment_raw).
    fn foot_comment_raw(&self) -> Vec<String> {
        Vec::new()
    }

    /// Comment written directly after a block-sequence item's `-` (`- # note` / `  k: v`), `#`
    /// included (#4231, #8484). `None` for non-YAML cursors or items without a dash comment.
    fn dash_wrapper_comment(&self) -> Option<String> {
        None
    }

    /// Create a cursor at the specified byte offset (0-indexed).
    ///
    /// Returns None if:
    /// - The offset is out of bounds
    /// - The offset doesn't correspond to a valid node
    /// - Position-based navigation is not supported
    fn cursor_at_offset(&self, _offset: usize) -> Option<Self> {
        None
    }

    /// Create a cursor at the specified line and column (1-indexed).
    ///
    /// Returns None if:
    /// - The position is out of bounds
    /// - The position doesn't correspond to a valid node
    /// - Position-based navigation is not supported
    fn cursor_at_position(&self, _line: usize, _col: usize) -> Option<Self> {
        None
    }

    /// Stream this cursor's value as JSON to the output.
    ///
    /// This enables M2 streaming optimization where navigation query results
    /// can be written directly to output without materializing OwnedValue.
    /// - `indent`: indentation width/unit (`IndentSpec::COMPACT` for compact)
    /// - `sort_keys`: sort mapping/object keys before writing (`-S`/`--sort-keys`)
    /// - `numbers`: which value-formatting convention to use (#1576) -- a
    ///   cursor type with no such distinction (YAML's own JSON-target
    ///   writer, which always behaves as yq's single convention) ignores it.
    ///
    /// Default implementation returns an error indicating streaming is not supported.
    fn stream_json<W: core::fmt::Write>(
        &self,
        _out: &mut W,
        _indent: IndentSpec,
        _sort_keys: bool,
        _numbers: JsonConvention,
    ) -> StreamResult {
        Err(StreamFailure::Fmt)
    }

    /// Stream this cursor's value as YAML to the output.
    ///
    /// This enables M2.5 streaming optimization for YAML output format.
    /// - `indent`: indentation width/unit (`IndentSpec::COMPACT` forces flow
    ///   style for the whole subtree); a node whose source used flow style
    ///   renders as flow regardless of `indent` (#707).
    /// - `sort_keys`: sort mapping/object keys before writing (`-S`/`--sort-keys`)
    ///
    /// Default implementation returns an error indicating streaming is not supported.
    fn stream_yaml<W: core::fmt::Write>(
        &self,
        _out: &mut W,
        _indent: IndentSpec,
        _sort_keys: bool,
    ) -> StreamResult {
        Err(StreamFailure::Fmt)
    }

    /// Like [`stream_yaml`](Self::stream_yaml), but also appends this
    /// cursor's own trailing comment (#710/#793) when it's a container -
    /// for callers displaying this cursor's value as a complete result in
    /// its own right (a navigated query result, or the whole document), as
    /// opposed to a value nested inside a parent that already appends its
    /// children's comments as it recurses.
    ///
    /// Default: delegates to `stream_yaml` unchanged. Correct for formats
    /// without a comment concept (JSON) and as a fallback for any
    /// `DocumentCursor` impl that doesn't override it; only YAML cursors
    /// need to override this.
    fn stream_yaml_as_document<W: core::fmt::Write>(
        &self,
        out: &mut W,
        indent: IndentSpec,
        sort_keys: bool,
    ) -> StreamResult {
        self.stream_yaml(out, indent, sort_keys)
    }

    /// Whether this cursor type implements the two `stream_sequence_*`
    /// methods below (#757).
    ///
    /// An *advance* capability probe rather than letting the callers discover
    /// it from an `Err(fmt::Error)` return: the fallback for an unsupported
    /// cursor is to materialize an `OwnedValue::Array` and stream that
    /// instead, and a caller can only switch to it safely while `out` is
    /// still untouched. `stream_json`/`stream_yaml` above get away with
    /// signalling "unsupported" through their return value because every
    /// caller of theirs gates on the output flags in advance
    /// (`can_use_m2_streaming` and friends); a `LazySeq`'s element shapes
    /// aren't knowable from the flags, so this one needs a real probe.
    fn supports_sequence_streaming() -> bool {
        false
    }

    /// Stream `cursors` as a single JSON array, one element per cursor,
    /// without materializing an `OwnedValue` for any of them (#757).
    ///
    /// Unlike [`stream_json`](Self::stream_json), the cursors need not be
    /// siblings — or even share one index — so this is what renders a `map`
    /// chain's drained output (`LazySeq::drain_atomic`), where each element is
    /// wherever in the source document its own sub-expression navigated to.
    ///
    /// Only called when [`supports_sequence_streaming`](Self::supports_sequence_streaming)
    /// answers `true`; the default is the same "not supported" signal
    /// `stream_json` uses.
    ///
    /// `numbers`: see [`stream_json`](Self::stream_json)'s own doc comment.
    fn stream_sequence_json<W: core::fmt::Write>(
        _cursors: &[Self],
        _out: &mut W,
        _indent: IndentSpec,
        _sort_keys: bool,
        _numbers: JsonConvention,
    ) -> StreamResult {
        Err(StreamFailure::Fmt)
    }

    /// `cursors` decoded to owned values under `S`, for a `group_by` group something has to
    /// hold as a value (#5306).
    ///
    /// The default walks each cursor, which is the only decode that can resolve an explicit
    /// tag (`!!str 1`) by the node's byte position. JSON has none, so its cursor decodes the
    /// node's value with the evaluator's own materializer instead, which skips that lookup
    /// for every container.
    fn to_owned_values<S: EvalSemantics>(cursors: &[Self]) -> Result<Vec<OwnedValue>, EvalError> {
        crate::jq::eval_generic::to_owned_all_cursors::<S, _>(cursors)
    }

    /// The YAML counterpart of
    /// [`stream_sequence_json`](Self::stream_sequence_json) (#757), rendering
    /// `cursors` as one block- or flow-style sequence.
    fn stream_sequence_yaml<W: core::fmt::Write>(
        _cursors: &[Self],
        _out: &mut W,
        _indent: IndentSpec,
        _sort_keys: bool,
    ) -> StreamResult {
        Err(StreamFailure::Fmt)
    }

    /// Check if the value at this cursor is falsy (null or false).
    ///
    /// Used for `--exit-status` flag handling without requiring full
    /// materialization. Default implementation returns false (conservative
    /// assumption); see
    /// [`StreamableValue::is_falsy`](crate::jq::stream::StreamableValue::is_falsy).
    ///
    /// A cursor whose scalar fails to decode (`"x\q"`) also answers `false`
    /// here, and that is harmless for `--exit-status` (#1805): every route
    /// that classifies a result also streams it, and the streamer raises the
    /// decode failure (`StreamFailure::Decode`) before the verdict can reach
    /// exit 0, so no validating pre-pass is needed on this path.
    // patchcov: coverage tolerate reason="unreachable: both implementors (JsonCursor, YamlCursor) override this; the default exists as the conservative-`false` contract a future implementor inherits (#3222)"
    fn is_falsy(&self) -> bool {
        false
    }
    // patchcov: coverage end

    /// Whether yq's `-e` reads this node, printed, as no match (#8181).
    ///
    /// yq tests the node it prints, by its tag and text: a `!!null` node, or a `!!bool` node whose
    /// text is `false`. So `False` and `!!bool no` (a `!!bool` spelled otherwise), a custom-tagged
    /// `false` or `~`, and an alias node are matches. An encoder other than YAML's prints an alias's
    /// target (`aliases_kept` false), and the target decides. A cursor that keeps no tag or
    /// spelling answers as [`is_falsy`](Self::is_falsy) does.
    fn is_yq_no_match(&self, aliases_kept: bool) -> bool {
        let _ = aliases_kept;
        self.is_falsy()
    }

    /// jq truthiness of the value at this cursor for a filter that branches on
    /// it (`not`, `if`, `and`, `or`, `select`, `//`, `any`, `all`), or the
    /// error a value the index could not read raises (#7449).
    ///
    /// Like [`is_falsy`](Self::is_falsy) it decodes nothing: a container is
    /// truthy whatever it holds (#2692), and a string is truthy whatever its
    /// escapes spell (#5308). Only a token the index already classified as
    /// unreadable (`tru`, `nulll`, `1.2.3`, #3035/#3222) has no truthiness, as
    /// it has no `type`: `nul` is not `null`, so neither answer would be jq's.
    /// The default is `is_falsy`'s answer, for a format whose index never
    /// presents such a token.
    fn truthiness(&self) -> Result<bool, EvalError> {
        Ok(!self.is_falsy())
    }

    /// Whether yq reads this node as truthy whatever it holds (#8997).
    ///
    /// yq v4.53.3 reads a node as falsy only when its tag is `!!null`, or it is a `!!bool` that
    /// is false. An alias node has no tag, and a node under any other tag is not one of the two,
    /// so both are truthy. `false` means the value decides, as
    /// [`truthiness`](Self::truthiness) does. Only yq mode asks.
    fn is_yq_truthy_node(&self) -> bool {
        false
    }

    /// Whether [`stream_yaml_as_document`](Self::stream_yaml_as_document) writes this cursor as
    /// only the verbatim header the first document carries, so that header's own line break
    /// already ends the output and the caller's per-result terminator must not follow (#5721).
    ///
    /// Only a YAML document with no content of its own (comment-only or blank-only input) is
    /// one. Default `false`: a format with no such header (JSON) always has a value line.
    fn is_header_only_document(&self) -> bool {
        false
    }
}

/// A value from a document (JSON value or YAML value).
///
/// Provides type inspection and conversion methods.
pub trait DocumentValue: Sized + Clone {
    /// The cursor type that navigates this document.
    type Cursor: DocumentCursor<Value = Self>;

    /// The type for iterating object fields.
    type Fields: DocumentFields<Value = Self, Cursor = Self::Cursor>;

    /// The type for iterating array elements.
    type Elements: DocumentElements<Value = Self, Cursor = Self::Cursor>;

    /// Check if this value is null.
    fn is_null(&self) -> bool;

    /// The text of a document null written other than `null` -- `~`, `Null`, `NULL`, or `""`
    /// for an empty value -- which yq mode keeps as an `OwnedValue::SpelledScalar` (ADR-0028,
    /// #2802). `None` for `null` itself, for anything that is not a null, and for formats with
    /// one spelling (JSON).
    fn null_spelling(&self) -> Option<&'static str> {
        None
    }

    /// Try to get as a boolean.
    fn as_bool(&self) -> Option<bool>;

    /// [`as_bool`](Self::as_bool) with the text of a document boolean written `True`, `TRUE`, `False`
    /// or `FALSE`, as [`null_spelling`](Self::null_spelling) is for a null: `None` beside `true` and
    /// `false` themselves. One method, so that the scalar's text is read once.
    fn as_spelled_bool(&self) -> Option<(bool, Option<&'static str>)> {
        self.as_bool().map(|b| (b, None))
    }

    /// Try to get as an i64.
    fn as_i64(&self) -> Option<i64>;

    /// Try to get as an f64.
    fn as_f64(&self) -> Option<f64>;

    /// The exact source text of this value if it's a number, so a
    /// materializing conversion (`to_owned`) can preserve jq's formatting
    /// (`1e100`, `1.0`, `-0.0`) instead of re-rendering the parsed value —
    /// see issue #387.
    ///
    /// Defaults to `None`. JSON overrides this for a `Number` token whose
    /// raw span is independently confirmed to be valid RFC 8259 number
    /// syntax (`crate::json::validate::is_valid_number`) -- the semi-index
    /// scanner accepts number *spans* more leniently than that grammar
    /// (leading zeros, multiple decimal points), so not every `Number`
    /// token qualifies (#966). YAML overrides it too (#918), but only for a
    /// finite float whose source text is independently confirmed safe and
    /// worthwhile to echo — see `YamlValue::number_literal`'s doc comment
    /// (`src/yaml/light.rs`); YAML's own plain-scalar grammar accepts
    /// spellings (hex/octal, leading-dot) that aren't JSON-legal, and ints
    /// never lose information through the bare-`Int` path, so both stay on
    /// this `None` default.
    fn number_literal(&self) -> Option<Cow<'_, str>> {
        None
    }

    /// The raw source text of this value if it is a number token, whatever
    /// its spelling -- [`number_literal`](Self::number_literal) minus the
    /// "preservable" gate (#2936). A lenient span this crate does not keep
    /// as a literal (a bare trailing dot, `14455058590201385605.`, until
    /// #6052 in jq mode) is still a decimal jq reads through its 17-digit
    /// rounding, so the mode-aware number readers
    /// (`eval_generic::document_number_f64_generic`) need the text, not the
    /// double `as_f64` already rounded once. Not a display contract: nothing
    /// echoes this text. Defaults to [`number_literal`](Self::number_literal),
    /// which is exactly right for YAML (its scalar text is what that
    /// override returns); JSON overrides it with the token's raw span.
    fn number_text(&self) -> Option<Cow<'_, str>> {
        self.number_literal()
    }

    /// [`number_text`](Self::number_text) when that text is an RFC 8259 number
    /// ([`is_valid_number`](crate::json::validate::is_valid_number)), `None`
    /// otherwise: a bridge token, a lenient span, a non-number. The readers that
    /// accept only a valid span (the math builtins of a document number) ask
    /// this rather than validating `number_text`'s answer themselves, so JSON
    /// can answer from one grammar pass over the raw span and skip the UTF-8
    /// pass `number_text` makes (#7315).
    fn valid_number_text(&self) -> Option<Cow<'_, str>> {
        self.number_text()
            .filter(|text| crate::json::validate::is_valid_number(text.as_bytes()))
    }

    /// The value this number token carries if it is the reindex bridge's
    /// computed-float token (`crate::json::validate::computed_float_token`,
    /// #2902), `None` for every other value.
    ///
    /// A materializer must consult this *before* [`number_literal`](Self::number_literal)
    /// / [`as_i64`](Self::as_i64) / [`as_f64`](Self::as_f64): the token
    /// deliberately fails the first two and decodes through the third, so a
    /// chain that falls through to `as_f64` and then records document
    /// provenance (`OwnedValue::from_document_float`) would re-bake the
    /// computed value into a decimal literal past yq's threshold -- the very
    /// re-spelling the token exists to prevent. Only the bridge's own JSON
    /// text can hold one -- the same bytes in a user document are a
    /// malformed number, not a token (#3034) -- so the default is `None`.
    fn bridge_computed_float(&self) -> Option<f64> {
        None
    }

    /// The `i64` this number token carries if it is the reindex bridge's
    /// computed-integer token (`crate::json::validate::computed_int_token`,
    /// #6275), `None` for every other value.
    ///
    /// Consulted at the same place as [`bridge_computed_float`](Self::bridge_computed_float),
    /// for the same reason: the token fails [`as_i64`](Self::as_i64) and decodes
    /// through [`as_f64`](Self::as_f64), so a materializer that fell through to
    /// it would hand a computed integer back as a `Float`.
    fn bridge_computed_int(&self) -> Option<i64> {
        None
    }

    /// The address of this number token's first byte in the document text,
    /// `None` for anything else and for a reindex bridge token (a computed
    /// value, not a parsed one).
    ///
    /// The identity jq gives a NaN it parsed (#3309): every read of one
    /// position answers the same address and no other live token does, so a
    /// materializer can key the NaN by it
    /// (`OwnedValue::document_nan_instance`). Defaults to `None`, which
    /// leaves a NaN a plain computed one; only JSON overrides it, since only
    /// jq mode compares by instance.
    fn number_token_address(&self) -> Option<usize> {
        None
    }

    /// Try to get as a string.
    fn as_str(&self) -> Option<Cow<'_, str>>;

    /// Why a scalar that is structurally a string could not be *decoded* --
    /// invalid UTF-8, an invalid escape, an invalid `\u` codepoint.
    ///
    /// [`as_str`](Self::as_str) collapses "not a string" and "a string this
    /// document cannot hand back" into the same `None`, which is how a
    /// decode failure used to reach a materializing conversion indis-
    /// tinguishable from an unknown type and degrade silently to `null`
    /// (#1098, #1247). This separates the two: `Some(reason)` means the
    /// semi-index accepted the span as a string token but the bytes behind
    /// it are not decodable, so a caller can raise a real error instead of
    /// guessing.
    ///
    /// Returns a `&'static str` rather than a formatted message so the
    /// check stays allocation-free and `no_std`-compatible; each format's
    /// own error type owns the wording (`JsonError::message`,
    /// `YamlStringError::message`), shared with its `Display`.
    ///
    /// Defaults to `None` -- correct for any implementation whose strings
    /// cannot fail to decode.
    fn string_decode_error(&self) -> Option<&'static str> {
        None
    }

    /// String form of this value when it appears as a mapping key.
    ///
    /// Unlike [`as_str`](Self::as_str), a key is always representable as a
    /// string and is never dropped: the default matches `as_str` (JSON object
    /// keys are always strings), but formats with non-string keys (YAML alias
    /// or complex keys) override this to stringify them rather than return
    /// `None`. Returning `None` here causes the entry to be discarded, so
    /// overrides should return `Some("")` instead of `None` for keys that have
    /// no scalar form (issue #222).
    fn key_string(&self) -> Option<Cow<'_, str>> {
        self.as_str()
    }

    /// This key's decoded string *and* the reason it would not decode, from
    /// one decode rather than two.
    ///
    /// The same three outcomes a key-displaying caller already has to tell
    /// apart, fused into one call:
    ///
    /// - `Err(reason)` -- the span is a string token whose bytes will not
    ///   decode, exactly [`string_decode_error`](Self::string_decode_error)'s
    ///   `Some(reason)` (#1247).
    /// - `Ok(None)` -- a key the format's *grammar* never allowed, exactly
    ///   [`key_string`](Self::key_string)'s `None` (#1194). Still raises.
    /// - `Ok(Some(key))` -- the decoded key.
    ///
    /// Asking those two accessors separately costs two full decodes of the
    /// same bytes on the *success* path, because neither format caches:
    /// `string_decode_error` and `key_string` both resolve through the same
    /// `as_str()`, which re-scans for the closing quote and, for a key
    /// holding any escape, re-runs the decode into a fresh allocation
    /// (#965 item 10). Every query that displays object keys pays it per
    /// key -- `keys`, `keys_unsorted`, `.`, `to_entries`, `-S` -- so the
    /// saving is on ordinary well-formed documents, not just malformed ones.
    ///
    /// Returns `&'static str` rather than an `EvalError` for the same reason
    /// `string_decode_error` does: the check stays allocation-free and
    /// `no_std`-compatible, with each format's own error type owning the
    /// wording. A caller that needs a real error wraps it
    /// (`EvalError::decode_failure`).
    ///
    /// The default is literally the two-call sequence it replaces, so an
    /// implementation that does not override it is unchanged. `StandardJson`
    /// and `YamlValue` override it to decode once; `YamlValue` keeps the
    /// two-call path for its `Alias` arm alone, where the two accessors
    /// genuinely disagree (see its override).
    ///
    /// Do not reach for this ahead of
    /// [`key_raw_unescaped`](Self::key_raw_unescaped) in a caller that has
    /// that fast path available: it decodes, and `key_hash_of` measured
    /// +10-12% on `wide_keys_unsorted` when a decoding check was tried
    /// before the raw span. *Below* that probe it is the right call --
    /// `key_hash_of` uses it there, and YAML, which has no raw-span
    /// override at all, reaches it for every key.
    // patchcov: coverage tolerate reason="unreachable: both implementors (StandardJson, YamlValue) override this to decode once; the default exists as the contract a future implementor inherits, and is deliberately the two-call sequence it replaces (#965)"
    fn decoded_key_str(&self) -> Result<Option<Cow<'_, str>>, &'static str> {
        if let Some(reason) = self.string_decode_error() {
            return Err(reason);
        }
        Ok(self.key_string())
    }
    // patchcov: coverage end

    /// Decode a key for a strict consumer, retaining the object-key context
    /// on a decode failure. Unlike the display-key helpers, this never uses
    /// a fallback spelling for undecodable bytes. `Ok(None)` still leaves
    /// a structurally malformed key's source diagnostic to the caller.
    fn decoded_key_str_checked(&self) -> Result<Option<Cow<'_, str>>, EvalError> {
        self.decoded_key_str()
            .map_err(|reason| EvalError::decode_failure(alloc::format!("{reason} in object key")))
    }

    /// The spelling a *map-building* caller keys this entry by, and whether
    /// that spelling is a **fallback** (`true`) that must never be treated as
    /// the same key as another entry spelled identically (#1642, #1749,
    /// #2519). `None` is [`key_display_string`]'s own `None` (#1194).
    ///
    /// Consulted only by [`resolve_display_key`], i.e. by a caller about to
    /// insert into an `IndexMap<String, _>`. It is deliberately *not* what
    /// `key_display_string_kind` answers: that one also feeds read-only
    /// walks (`push_generic_document_validation_error` behind `select`/`if`)
    /// that keep both entries on a stream, where refusing a complex-key
    /// collision would diverge from the reference for no data-loss reason.
    ///
    /// The default is `key_display_string_kind` -- a fallback is exactly a
    /// decode failure, which is JSON's whole story. `YamlValue` overrides it
    /// with `YamlValue::key_string_kind`, which also flags a *complex* key
    /// (mapping, sequence, `null`, a non-string or unresolved alias): it
    /// decodes cleanly to `""` (#222), so without this two different complex
    /// keys looked like an ordinary repeated key and silently merged under
    /// last-key-wins. An override must return the same *spelling* as the
    /// default and differ only in the flag, and must derive the flag from
    /// the branch that produced the spelling, so the two cannot disagree.
    fn display_key_kind(&self) -> Option<(Cow<'_, str>, bool)> {
        key_display_string_kind(self)
    }

    /// Like [`display_key_kind`](Self::display_key_kind), but returns `Err(reason)` when the key
    /// is a string (or alias to a string) whose bytes fail to decode, instead of substituting a
    /// fallback spelling (#8511). YAML collection keys (`Mapping`/`Sequence`) return
    /// `Ok(Some(("", false)))` because yq mode keeps them apart via `KeyNote::Collection` (step 5e
    /// of ADR-0034, #6547); non-string/unresolved alias keys still return `Ok(Some(("", true)))`
    /// so [`DisplayKeyGuard`] catches collisions on them.
    fn display_key_kind_checked(&self) -> Result<Option<(Cow<'_, str>, bool)>, &'static str> {
        self.decoded_key_str().map(|opt| opt.map(|k| (k, false)))
    }

    /// The text a key reads as when its bytes do not decode but the document's reader substitutes
    /// them (yq's JSON reader turns each invalid byte into U+FFFD, #4536), or `None` for a key that
    /// decodes, or one that stays undecodable. A `keys` element made of such a key's cursor would
    /// be decoded as a *value* and refused, so the walks that hand key cursors on as elements use
    /// this text instead (#4741). `None` for every format whose bytes are validated up front.
    fn substituted_key_text(&self) -> Option<alloc::string::String> {
        None
    }

    /// Whether this key has no scalar form at all -- a YAML mapping,
    /// sequence, `null`, or an alias that does not resolve to a string (#222).
    ///
    /// Such a key stringifies to `""` ([`key_string`](Self::key_string)), which
    /// is a placeholder rather than an identity: two different complex keys
    /// are not a repeated key, so `key_hash_of` gives them no hash and a
    /// duplicate-key collapse never merges them (#1740, the sibling of #1385's
    /// "a key that will not decode is never a duplicate"). The one exception is yq's own `.[]` and
    /// `map(f)`, which read a collection key's empty text and collapse them
    /// ([`key_collapses_as_empty`](Self::key_collapses_as_empty), #7292). `false` for every
    /// format whose keys are all strings, which is what lets the check fold
    /// away on JSON's path.
    fn key_is_complex(&self) -> bool {
        false
    }

    /// Whether this key is a collection (a YAML mapping or sequence), which `.[]` and `map(f)`
    /// collapse as one key (#7292).
    ///
    /// Real yq's iteration keys a mapping's members by their key node's text, and a collection's
    /// text is empty: every collection key of a mapping, however different, is the same key to
    /// `.[]`, and the same as a plain `""` key. `length`, `keys` and `to_entries` do not collapse
    /// (yq keeps every member there), so only the walks that collapse a repeated key under yq's
    /// `.[]` ask this, through `collapse_key_hash_of`. An alias key is not one: yq reads it as
    /// the alias's name, whatever it points at. `false` for every format whose keys are strings.
    fn key_collapses_as_empty(&self) -> bool {
        false
    }

    /// Whether the per-object key index may hold this key (#4003).
    ///
    /// The index finds a member by the hash of its decoded key, which is the lookup a
    /// format's own walk performs only when the walk matches every key by its decoded text.
    /// A format whose walk skips some keys (YAML does not match an alias key by
    /// name, and matches a collection key only to `""`) answers `false` for those, and an
    /// object holding one keeps the walk. `true` by default.
    fn key_is_indexable(&self) -> bool {
        true
    }

    /// This value's raw source bytes when it is a string key whose span
    /// needs no decoding -- byte-identical to what
    /// [`key_string`](Self::key_string) would return.
    ///
    /// Lets the duplicate-key probe hash a key without decoding it (#1514);
    /// see `ascii_key_hash` for why that substitution is sound. Defaults to
    /// `None`, which sends the caller to `key_string`. JSON overrides it for
    /// an escape-free string span; YAML does not -- yq keeps every
    /// occurrence, so no probe runs there at all.
    fn key_raw_unescaped(&self) -> Option<&[u8]> {
        None
    }

    /// [`key_raw_unescaped`](Self::key_raw_unescaped) plus the byte position
    /// immediately past the key's closing quote, from the same single scan
    /// (#3343).
    ///
    /// A caller that hashes a key *and* checks the `:` after it
    /// (`key_hash_and_end_of`) would otherwise scan the key twice -- once to
    /// find the closing quote for the span, again for
    /// [`text_end`](Self::text_end). Defaults to `None`; JSON overrides it. It
    /// answers `None` wherever `key_raw_unescaped` does (an escape, a span
    /// shorter than its two quotes) and also for an unterminated span, so a
    /// caller that falls back to `key_hash_of`/`text_end` on `None` sees
    /// exactly what the two separate calls would have said.
    fn key_raw_unescaped_with_end(&self) -> Option<(&[u8], usize)> {
        None
    }

    /// This key's raw source-text span (quotes stripped), regardless of
    /// whether the bytes inside it actually decode.
    ///
    /// Unlike [`key_raw_unescaped`](Self::key_raw_unescaped), which bails
    /// out to `None` on any escape at all, this answers for an escaped-but-
    /// undecodable span too -- it exists solely as a display fallback for
    /// `key_display_string` (#1642), never for identity or hashing.
    /// Defaults to `None`; JSON overrides it, YAML does not (a decode
    /// failure there falls back to `""`, matching its existing
    /// [`key_string`](Self::key_string) convention for any key with no
    /// scalar form).
    fn key_raw_source_span(&self) -> Option<&[u8]> {
        None
    }

    /// The byte position of this value's own text token, when it was
    /// decoded from an already-resolved cursor position rather than
    /// computed (arithmetic, construction) -- letting a caller reuse it for
    /// [`DocumentCursor::preceding_delimiter_ok`]'s delimiter-gap check
    /// (#1677) instead of paying for a second cursor lookup to re-derive
    /// the same position.
    ///
    /// Defaults to `None`. JSON overrides it for the two token-shaped
    /// variants whose own struct already carries this position
    /// (`JsonString`/`JsonNumber`, per their own `start()` doc comments,
    /// #1643).
    fn text_start(&self) -> Option<usize> {
        None
    }

    /// The byte position immediately past this value's own text span, when
    /// resolvable without a fresh cursor lookup -- lets a caller that holds
    /// only a key check the delimiter *forward* from here via
    /// [`DocumentCursor::following_colon_ok`] instead of resolving its
    /// value's `text_position()` (#1677). Defaults to `None`; JSON
    /// overrides it for `String` keys (`JsonString::end`), the only variant
    /// this is used for -- a key is never a `Number` on a well-formed
    /// document, and #1194's own check already refuses one that is.
    fn text_end(&self) -> Option<usize> {
        None
    }

    /// The byte position immediately past this value's own text span, given
    /// `start` (this value's own already-resolved opening position, e.g.
    /// [`DocumentCursor::text_position`]) -- #2243, the trait-level
    /// generalization of `crate::json::light`'s own free-function
    /// `scalar_end_pos`, which this and that function's remaining callers
    /// (`stream_json_pretty`) both now share one definition for.
    ///
    /// Unlike [`text_end`](Self::text_end), this takes `start` explicitly
    /// rather than assuming the value carries its own position: `Bool`/
    /// `Null` need one to answer at all (JSON's own `StandardJson::Bool`/
    /// `::Null` variants carry no position, only their two/four/five-byte
    /// spelling once a start is known), and `String`/`Number` -- which do
    /// carry their own position -- still accept `start` for a uniform
    /// signature rather than a third arm just for them.
    ///
    /// `None` for a container (`Array`/`Object`) is deliberate, not a gap:
    /// a container's own last child may have arbitrary trailing whitespace
    /// before its closing bracket, so its end position is only knowable via
    /// a real cursor lookup at that depth, not derivable from `start` alone
    /// -- callers checking a trailing gap treat `None` here as "can't
    /// determine, skip" (matching `scalar_end_pos`'s own original doc
    /// comment); the last child's check then asks
    /// [`DocumentCursor::container_text_end`] (#5654). Defaults to `None`;
    /// JSON overrides it for every scalar variant.
    fn scalar_text_end(&self, start: usize) -> Option<usize> {
        let _ = start;
        None
    }

    /// Try to get as object fields.
    fn as_object(&self) -> Option<Self::Fields>;

    /// The object's fields as a key-listing builtin sees them: the mapping's own entries, a
    /// `<<` merge key among them as an ordinary key (#3556). [`as_object`](Self::as_object) is
    /// the *value* view, where a merge is spliced in; yq's `keys`, `length`, `to_entries` and
    /// `has` count the entries the mapping spells. Only a YAML mapping that holds a merge key
    /// differs, so the default is `as_object`.
    fn as_object_listed(&self) -> Option<Self::Fields> {
        self.as_object()
    }

    /// The object's fields as yq *renders* them (`-o json`, `tojson`, a value nested in another one, #4983,
    /// #4987). [`as_object`](Self::as_object) is the iteration (`.[]`, `.[] | key`); only a YAML mapping that holds
    /// a merge key differs, so the default is `as_object`.
    fn as_object_rendered(&self) -> Option<Self::Fields> {
        self.as_object()
    }

    /// Try to get as array elements.
    fn as_array(&self) -> Option<Self::Elements>;

    /// Get the type name for error messages.
    fn type_name(&self) -> &'static str;

    /// Check if this is an error value.
    fn is_error(&self) -> bool;

    /// Get error message if this is an error.
    fn error_message(&self) -> Option<&'static str>;

    /// The node of the document this value is, when it is a whole container a cursor can still
    /// name (#8332): the value entry ([`crate::jq::eval_generic::eval`]) then runs a program the
    /// call machine takes over that node, read through the document's index, as
    /// [`crate::jq::eval_generic::eval_with_cursor`] does.
    ///
    /// `None` by default, and for a scalar or a list advanced past its first member or element
    /// (a suffix of its container, not the container): the value entry then runs the program over
    /// the value's materialized copy where [`Self::machine_reads_copy`] says the copy is the value,
    /// and on the shipped route otherwise. An under-report costs the machine, never a wrong answer.
    #[inline]
    fn own_cursor(&self) -> Option<Self::Cursor> {
        None
    }

    /// Whether a program reads this value's materialized copy (`to_owned`) as the shipped
    /// evaluators read the value itself, so that the value entry may run a program the call
    /// machine takes over the copy when the value names no node ([`Self::own_cursor`], #8332).
    ///
    /// `false` by default, and for every container: a list advanced past its first member does
    /// not materialize (its first member is read as its container's first, behind a `,`, and
    /// refused as malformed JSON). JSON answers `true` for a scalar. A YAML scalar answers `false`:
    /// in jq mode its copy follows YAML's own scalar rules (`0x1F` copies as the number 31, `.nan`
    /// as `null`) where the shipped route reads the text it holds (`0x1F | length` is 4), so it
    /// keeps the shipped route and its answers.
    #[inline]
    fn machine_reads_copy(&self) -> bool {
        false
    }

    // ========== Helper type-checking methods ==========

    /// Check if this value is a boolean.
    #[inline]
    fn is_bool(&self) -> bool {
        self.as_bool().is_some()
    }

    /// Check if this value is a number (integer or float).
    #[inline]
    fn is_number(&self) -> bool {
        self.as_i64().is_some() || self.as_f64().is_some()
    }

    /// Check if this value is a string.
    #[inline]
    fn is_string(&self) -> bool {
        self.as_str().is_some()
    }

    /// Check if this value is an array.
    #[inline]
    fn is_array(&self) -> bool {
        self.as_array().is_some()
    }

    /// Check if this value is an object.
    #[inline]
    fn is_object(&self) -> bool {
        self.as_object().is_some()
    }

    /// Check if this value is iterable (array or object).
    #[inline]
    fn is_iterable(&self) -> bool {
        self.is_array() || self.is_object()
    }
}

/// Iterator-like access to object fields.
///
/// Only `Clone`, not `Copy`: YAML fields backing a merge-resolved mapping
/// (`<<: *anchor`) hold an `Rc`-shared entry list rather than a bare cursor,
/// so cloning is O(1) but not a bitwise copy (see `YamlFields` in
/// `src/yaml/light.rs`).
#[allow(clippy::type_complexity)] // STYLE-0004: uncons returns the cons-list contract (field, rest); the nested tuple is intentional
pub trait DocumentFields: Sized + Clone {
    /// The value type for keys and values.
    type Value: DocumentValue;

    /// The cursor type.
    type Cursor: DocumentCursor<Value = Self::Value>;

    /// Whether these fields are a merge-resolved view of a YAML mapping (#6723): some of the values
    /// they list sit in another node (a `<<` source's anchor), not under the mapping itself. Only a
    /// YAML mapping that holds a merge key answers `true`.
    #[inline]
    fn is_merge_resolved(&self) -> bool {
        false
    }

    /// Whether these fields hold a single copied YAML merge key (`<<`) naming an alias source (or a
    /// sequence with at least one alias source) that must be spliced into its members when printed
    /// as YAML without a surviving alias mark (#8766).
    ///
    /// Also returns `true` for a re-indexed JSON bridge object whose original `ObjectMap` carried
    /// `copied_merge == true`.
    #[inline]
    fn has_resolvable_merge_key(&self) -> bool {
        false
    }

    /// Get the first field and remaining fields.
    #[allow(clippy::type_complexity)] // STYLE-0004: uncons returns the cons-list contract (field, rest); the nested tuple is intentional
    fn uncons(&self) -> Option<(DocumentField<Self::Value, Self::Cursor>, Self)>;

    /// [`uncons`](Self::uncons) without the two values: the first field's key cursor and value
    /// cursor, and the remaining fields (#8327).
    ///
    /// A field's `key` and `value` are always its cursors' `value()` (`JsonField::key`,
    /// `YamlField::key`), so a walk that reads them can take them from the cursors it holds. This
    /// is the shape that keeps the walk off the `DocumentField` `uncons` returns: that struct holds
    /// two `StandardJson` enums built with byte, half-word and word stores and then copied out
    /// with 16-byte loads, a store-to-load forwarding failure on every field of the validation
    /// walk `sort_by`, `select` and the other `_by` forms run over each element.
    #[inline]
    #[allow(clippy::type_complexity)] // STYLE-0004: the cons-list contract, as `uncons`
    fn uncons_cursors(&self) -> Option<(Self::Cursor, Self::Cursor, Self)> {
        let (field, rest) = self.uncons()?;
        Some((field.key_cursor, field.value_cursor, rest))
    }

    /// Find a field by name.
    ///
    /// `Err` on the same terms [`find_cursor`](Self::find_cursor) already
    /// documents for its own `Result` (#1995 review): widened to match, so
    /// a caller reached through this trait method rather than a format's
    /// own inherent `find` can't silently miss a malformed-key error a
    /// format's implementation raises -- structurally, not just by
    /// convention. YAML's own implementation always answers `Ok` (its
    /// grammar has no equivalent "keys must be strings" rule to enforce).
    fn find(&self, name: &str) -> Result<Option<Self::Value>, EvalError>;

    /// Find a field by name and return a cursor to its value.
    ///
    /// Must agree with [`find`](Self::find) on which field wins when a name
    /// is repeated -- both formats keep the *last* duplicate key here
    /// (YAML: #174; JSON: #1251, matching real jq/RFC 8259), so callers can
    /// switch between the two without a behavior change. This is the
    /// opposite of YAML's own genuine-duplicates *preservation* elsewhere
    /// (`to_entries`'s cursor-native walk, #443) -- `find`/`find_cursor`
    /// answer "what does this key resolve to", `to_entries` answers "what
    /// are all the entries", and only YAML keeps every entry distinct for
    /// the latter question.
    ///
    /// `Err` when the *winning* field's own key or value is preceded by a
    /// malformed delimiter (#1677) -- a targeted lookup such as `.a` never
    /// walks every sibling the way `.[]`/`length`/`keys` do, so it is the
    /// one access pattern that needs its own check rather than inheriting
    /// one from a shared walk. Only the winning field pays for it (JSON
    /// overrides this to check after resolving which occurrence wins, not
    /// during the search); every other format's default answers `Ok` via
    /// [`DocumentCursor::preceding_delimiter_ok`]'s own no-op default.
    ///
    /// Also `Err` when *any* sibling's key isn't string-shaped at all
    /// (#1995, JSON only -- unlike the `,`/`:` check above, this one is
    /// checked as each candidate is found during the search, not deferred
    /// to the winner alone, since the document is malformed the moment any
    /// member's key isn't a string, whether or not that member is the one
    /// this lookup would otherwise have returned).
    fn find_cursor(&self, name: &str) -> Result<Option<Self::Cursor>, EvalError>;

    /// [`find_cursor`](Self::find_cursor), plus how many members the lookup
    /// walked (#3913).
    ///
    /// The count is what lets `eval_generic` tell a wide object from a small
    /// one without a walk of its own: a lookup that had to visit many members
    /// is the one a `KeyIndex` would have
    /// answered in one probe. It is only meaningful alongside an `Ok`.
    ///
    /// The default answers `0`, "not wide", so a format that does not support
    /// the index (YAML) is never asked to build one.
    fn find_cursor_counted(&self, name: &str) -> (Result<Option<Self::Cursor>, EvalError>, usize) {
        (self.find_cursor(name), 0)
    }

    /// [`find_cursor_counted`](Self::find_cursor_counted) for several names at once (#7260):
    /// `found[i]` is what the lookup of `names[i]` answers, and an `Err` is the error the first
    /// of those lookups that fails raises, with `found` then meaningless. `found` is as long as
    /// `names`. The count is the walk's, as for one name.
    ///
    /// The default looks each name up in turn. JSON walks the members once for all of them
    /// (`[.id, .name]` read every member twice), which answers the same because every error a
    /// lookup there raises is one the others would raise too: a key that is not a string is a
    /// fault of the walk, whatever the name, and a bad gap around the winner or after the last
    /// member is the same document's [`EvalError::malformed_json_text`].
    fn find_cursors_counted(
        &self,
        names: &[&str],
        found: &mut [Option<Self::Cursor>],
    ) -> (Result<(), EvalError>, usize) {
        find_cursors_one_by_one(self, names, found)
    }

    /// The key node of the first member this list still holds, or `None` for
    /// an exhausted list or a format that does not support the key index
    /// (#3913).
    ///
    /// Its [`node_id`](DocumentCursor::node_id) names the list: two lists
    /// that start at the same key node are the same list, because the rest
    /// of an object is determined by where it starts. That is the identity a
    /// `KeyIndex` is filed under, so a
    /// partly consumed list (whose head is a later key node) can never be
    /// answered from the index of the whole object.
    fn head_key_cursor(&self) -> Option<Self::Cursor> {
        None
    }

    /// Whether any field has this key -- existence only, no particular
    /// occurrence's value.
    ///
    /// Deliberately **not** `find(name).is_some()`: `find` must walk every
    /// field to honour last-duplicate-key-wins for the *value* it returns,
    /// where existence alone can stop at the first match (#1739). Also
    /// deliberately **not** a walk matching only a literal string-shaped
    /// key (`find`'s own JSON/YAML implementations do that, each skipping a
    /// key that fails to *decode*, #1247, and YAML's skipping an
    /// `Alias`-typed key entirely, a separate, narrower gap than this
    /// method needs to share): this method uses
    /// [`key_display_string`], the exact function [`keys`](Self::keys)'s
    /// own default is built on, so `contains` and `keys` always agree on
    /// which spelling a key resolves to -- decode-failure keys included via
    /// #1642's lossy-fallback substitution, and an alias-typed YAML key
    /// resolved exactly as far as `keys`/`.` themselves resolve it, no
    /// further (a code-review round on #1739 shipped a version calling the
    /// whole-value `as_str()` instead, which fully resolves an alias
    /// *chain* and so silently disagreed with `keys()`'s own single-hop
    /// resolution for a 2+-hop alias key -- reusing `key_display_string`
    /// directly closes that gap structurally rather than chasing each
    /// resolution depth by hand).
    ///
    /// A structurally malformed member (#1194, `key_display_string` ->
    /// `None`) never matches here -- `keys` itself doesn't silently drop
    /// such a member either, but raises rather than omitting it, so this
    /// isn't full behavioral parity with `keys`, just agreement on which
    /// *spelling* a resolvable key displays as.
    ///
    /// Walks via [`uncons_key`](Self::uncons_key), not
    /// [`uncons`](Self::uncons): the latter also materializes each field's
    /// *value*, a real, measured cost (#1514) this existence-only check has
    /// no use for.
    fn contains(&self, name: &str) -> bool {
        let mut fields = self.clone();
        while let Some((key, _key_cursor, rest)) = fields.uncons_key() {
            if key_display_string(&key).is_some_and(|k| k.as_ref() == name) {
                return true;
            }
            fields = rest;
        }
        false
    }

    /// [`contains`](Self::contains), refusing an object whose members the
    /// format's grammar never allowed (#1194's unpaired tail, #1677's
    /// missing/doubled `,`/`:`, #2261's trailing stray comma after a real
    /// last field) -- `has(key)`'s own check for objects.
    ///
    /// **Preserves `contains`'s own early exit on a match** -- unlike every
    /// other #2261 fix, which rides an already-mandatory full walk for
    /// free, checking the trailing gap here would mean walking *past* a
    /// match purely to look for a fault that might not even exist, on a
    /// method whose whole point (like `keys_unsorted[0]`/`first`, #1629's
    /// own precedent) is answering without walking the rest of the object.
    /// Measured: on a 1,000,000-key well-formed object, `has("k0")` (the
    /// very first key) went from ~0.03s to ~0.12s under a first-draft
    /// version of this fix that dropped the early exit entirely -- a real
    /// ~4x regression for exactly the case #1629 exists to keep cheap.
    ///
    /// So a match's own trailing-gap answer rides the *cheapest* available
    /// signal instead: `key_cursor.next_sibling()` is the matched field's
    /// own value (the same O(1) BP hop [`DistinctKeyCursors::trailing_gap_ok`]
    /// uses), and *that* cursor's own `next_sibling()` answers "is there
    /// another field after this one" for free, no walk required. Only when
    /// the match turns out to *be* the object's real last field --
    /// `{"a":1,} | has("a")`, this issue's own repro -- does checking cost
    /// anything at all, and even then it's one more O(1) hop, not a walk.
    /// A match that is *not* the last field takes the exact
    /// #1629/#1770-established trade every other early-exit consumer in
    /// this codebase already takes: `{"a":1,"b":2,} | has("a")` matches
    /// "a" and returns before ever reaching "b"'s own trailing comma --
    /// a documented, narrower gap, not silently wrong the way the
    /// unpatched method was on its own headline repro.
    ///
    /// A *non-match* still has to walk to the true end regardless (the
    /// existing shape `contains` itself already has), so that path's own
    /// #1194/#1677/#2261 checks stay free, exactly like every other #2261
    /// fix.
    ///
    /// An undecodable/unstringifiable key (`key_display_string` -> `None`)
    /// still just fails to match, exactly as `contains` already documents
    /// for itself -- this method closes the #1194/#1677/#2261 *structural*
    /// gaps `contains` never checked at all, not the separate, already-
    /// accepted "isn't full behavioral parity with `keys`" divergence
    /// `contains`'s own doc comment describes.
    ///
    /// **#2288: a non-string sibling key (`{"a":1,123:2}`, #1194/#1995's own
    /// `key_is_malformed`) is caught only when visited *before* the match**
    /// -- exactly the same early-exit trade as the trailing-comma case
    /// above, and for the identical reason: detecting a non-string key
    /// *anywhere* in the object (not just at a fixed, cheaply-reachable
    /// position like "the object's real last field") has no O(1) shortcut
    /// from the matched key's own cursor, so catching one strictly *after*
    /// the match would mean walking past the match regardless -- the exact
    /// cost #1739 exists to avoid. `{"a":1,123:2} | has("a")` (this issue's
    /// own headline repro) therefore still answers `true` rather than
    /// raising, since "a" is visited *before* 123 ever is; `{123:1,"a":2} |
    /// has("a")` does now correctly raise, since 123 is visited first. A
    /// non-match still walks to the object's true end regardless (the
    /// existing shape `contains` itself already has), so every sibling key
    /// is checked there, match-position dependence and all.
    fn contains_checked(&self, name: &str) -> Result<bool, EvalError> {
        self.contains_checked_counted(name).0
    }

    /// [`contains_checked`](Self::contains_checked), plus how many members the
    /// walk visited (#4002): the count is what lets a caller tell a wide
    /// object from a small one without a walk of its own, as for
    /// [`find_cursor_counted`](Self::find_cursor_counted). Meaningful only
    /// alongside an `Ok`.
    fn contains_checked_counted(&self, name: &str) -> (Result<bool, EvalError>, usize) {
        let mut visited = 0usize;
        let found = (|| -> Result<bool, EvalError> {
            let mut fields = self.clone();
            let mut is_first = true;
            // The last key cursor seen, for the *non-match* exhaustion path
            // below -- that walk always reaches the true end regardless (the
            // same shape `contains` itself already has), so its own trailing
            // check is free, unlike the early-exit match path above.
            let mut last_key_cursor: Option<Self::Cursor> = None;
            while let Some((key, key_cursor, rest)) = fields.uncons_key() {
                visited += 1;
                // #1677/#2288: cheap per-key checks, riding the walk `contains`
                // already makes regardless of early exit -- no extra cost,
                // early-exit or not. `display` being `None` (#1194/#1995) means
                // a key the format's grammar never allowed at all (a non-string
                // JSON key); the delimiter checks catch a missing/doubled
                // `,`/`:` around a key that *is* well-shaped. Both only cover
                // keys actually visited before a match -- see this method's own
                // doc comment for why a malformed key strictly *after* the
                // match is a documented, accepted gap, not something this walk
                // closes.
                //
                // `key_display_string_kind` once, not `key_is_malformed` (#1194
                // check) plus a separate `key_display_string` (match check) --
                // `key_is_malformed(k) == key_display_string_kind(k).is_none()`
                // by construction (code review on this fix caught the
                // redundant second decode pass a naive two-call version would
                // pay for every key, every `has()` call).
                let display = key_display_string_kind(&key);
                if display.is_none()
                    || !key_delimiter_ok::<Self>(&key, &key_cursor, is_first)
                    || !key_only_value_delimiter_ok::<Self>(&key, &key_cursor)
                {
                    return Err(self.malformed_member_error());
                }
                if display.is_some_and(|(k, _is_fallback)| k.as_ref() == name) {
                    // #2261: free exactly when the match is also the last
                    // field -- see this method's own doc comment for why a
                    // match elsewhere accepts the documented early-exit trade
                    // instead of paying for a walk to confirm one way or
                    // the other.
                    if let Some(value_cursor) = key_cursor.next_sibling() {
                        if value_cursor.next_sibling().is_none()
                            && !trailing_element_gap_ok(&value_cursor, b'}')
                        {
                            return Err(self.malformed_member_error());
                        }
                    }
                    return Ok(true);
                }
                last_key_cursor = Some(key_cursor);
                fields = rest;
                is_first = false;
            }
            if fields.ends_unpaired() {
                return Err(self.malformed_member_error());
            }
            // #2261: no match found anywhere, so this walk already reached the
            // object's true end -- the trailing-gap check is free here, same
            // as every other #2261 fix, via `last_field_trailing_gap_ok`
            // (#2307), consolidating what used to be a fourth inline copy of
            // this same hop-then-check shape.
            if !last_field_trailing_gap_ok(last_key_cursor, b'}') {
                return Err(self.malformed_member_error());
            }
            Ok(false)
        })();
        (found, visited)
    }

    /// Check if there are no fields.
    fn is_empty(&self) -> bool;

    /// Whether this field list ends on a child with no sibling to pair as
    /// its value -- structurally malformed input the format's index
    /// accepted anyway (#1194).
    ///
    /// JSON overrides this: its semi-index recovers an object's members by
    /// pairing the container's parenthesis-tree children two at a time and
    /// checks neither the key's type nor the count's parity, so
    /// `{"a":1,"b"}` indexes exactly as cleanly as `{"a":1}` does. Every
    /// other format validates while parsing and can never present one, so
    /// the default is `false` and costs them nothing.
    ///
    /// **Ask it of the list a walk has *finished* on, not the one it
    /// starts from.** On an exhausted list this is O(1) -- the answer comes
    /// from a `None` cursor without touching the tree. On the head of a
    /// list it answers only for the *first* child, which is true just for a
    /// single-member object like `{invalid}`: a trailing orphan behind any
    /// well-formed field reads as `false`, which is the mistake #1194's own
    /// first cut made in the `keys_unsorted` writer.
    fn ends_unpaired(&self) -> bool {
        false
    }

    /// The error to raise for a member this format's index accepted but the
    /// format's grammar does not -- an unpaired child, or a key that is not a
    /// string (#1194).
    ///
    /// A method rather than a fixed string at each call site so that one
    /// document reports the *same* cause however it is reached. JSON overrides
    /// it to re-run its strict validator, which names the real syntax error
    /// (`expected string key, found 'i'`); the generic evaluator cannot do
    /// that itself, because [`DocumentCursor`] exposes `text_position` but not
    /// the document bytes the validator needs.
    ///
    /// The default is unreachable for every format shipped today --
    /// [`ends_unpaired`](Self::ends_unpaired) is `false` and every key
    /// stringifies -- so it exists to keep a future format honest rather than
    /// to be seen.
    fn malformed_member_error(&self) -> EvalError {
        // #2286: decode_failure, not new -- see malformed_delimiter_error's
        // identical reasoning just above.
        EvalError::decode_failure("Invalid document text: malformed object member")
    }

    /// Walk one field, materializing only its key.
    ///
    /// [`uncons`](Self::uncons) builds a whole [`DocumentField`], which
    /// means constructing the field's *value* as well -- wasted for a
    /// caller that only ever looks at keys, and not cheap. Routing the
    /// `keys_unsorted` writer through `uncons` rather than a key-only walk
    /// measured **+89% at 10 MB and +100% at 100 MB** on a wide object
    /// with duplicate detection switched off entirely (#1514) -- it was the
    /// whole of that path's cost, dwarfing the detector it was carrying.
    ///
    /// The default delegates to `uncons`, so a format pays nothing to
    /// ignore it; JSON overrides it.
    fn uncons_key(&self) -> Option<(Self::Value, Self::Cursor, Self)> {
        let (field, rest) = self.uncons()?;
        Some((field.key, field.key_cursor, rest))
    }

    /// Visit every field as `(key, value, key cursor, value cursor)`, stopping at the
    /// first error, then check the list ended where it should (#2664).
    ///
    /// [`uncons`](Self::uncons) per member builds a whole [`DocumentField`]
    /// (176 bytes for YAML), and returns it with the rest of the list through
    /// memory; this hands the four things a walk that checks no member
    /// delimiters ([`DocumentCursor::HAS_DELIMITER_CHECKS`] is `false`) reads
    /// to a callback instead, with the key cursor for its note (#6547) and
    /// nothing to move.
    ///
    /// The default is the `uncons` loop, so a format pays nothing to ignore
    /// it; YAML overrides it with its own iterator.
    fn try_for_each_member(
        &self,
        mut each: impl FnMut(
            Self::Value,
            Self::Value,
            Self::Cursor,
            Self::Cursor,
        ) -> Result<(), EvalError>,
    ) -> Result<(), EvalError> {
        let mut f = self.clone();
        while let Some((field, rest)) = f.uncons() {
            each(field.key, field.value, field.key_cursor, field.value_cursor)?;
            f = rest;
        }
        if f.ends_unpaired() {
            return Err(f.malformed_member_error());
        }
        Ok(())
    }

    /// Walk every field, keeping every occurrence of a repeated key in
    /// document order.
    ///
    /// Callers that must honour the evaluation mode's duplicate-key rule
    /// should use the free [`effective_fields`] instead; this is the raw
    /// walk it builds on.
    fn all_fields(&self) -> Vec<DocumentField<Self::Value, Self::Cursor>> {
        let mut out = Vec::new();
        let mut fields = self.clone();
        while let Some((field, rest)) = fields.uncons() {
            out.push(field);
            fields = rest;
        }
        out
    }

    /// Count the number of fields.
    fn len(&self) -> usize {
        let mut count = 0;
        let mut fields = self.clone();
        while let Some((_, _, rest)) = fields.uncons_cursors() {
            count += 1;
            fields = rest;
        }
        count
    }

    /// Collect all field names.
    fn keys(&self) -> Result<Vec<String>, EvalError> {
        let mut keys = Vec::new();
        let mut fields = self.clone();
        let mut is_first = true;
        while let Some((key_cursor, value_cursor, rest)) = fields.uncons_cursors() {
            // A key that will not *decode* (#1247/#1385) is preserved via
            // its raw source span rather than raised on (#1642) -- `keys`
            // must agree with `length`/`keys_unsorted`/`.` on whether such
            // a key is present. A key that will not stringify at *all* is a
            // different, structural fault the format's grammar never
            // allowed (#1194) and still raises.
            let key_value = key_cursor.value();
            let Some(key) = key_display_string(&key_value) else {
                return Err(fields.malformed_member_error());
            };
            // #1677/#8350: check both delimiters from the cursors without
            // materializing the field's value into a `DocumentField`.
            if !member_delimiters_ok::<Self>(&key_value, &key_cursor, None, &value_cursor, is_first)
            {
                return Err(fields.malformed_member_error());
            }
            keys.push(key.into_owned());
            fields = rest;
            is_first = false;
        }
        if fields.ends_unpaired() {
            return Err(fields.malformed_member_error());
        }
        Ok(keys)
    }
}

/// A 64-bit hash of a key, and whether every byte of it was ASCII.
///
/// Mixes eight bytes per multiply rather than one, then runs a splitmix64
/// finalizer so the low bits [`KeyHashes`] indexes on are as well
/// distributed as the high ones. No dependency and no `HashMap` (this
/// module is `no_std` + `alloc`), and deterministic across runs.
///
/// Hash quality only affects *speed* -- every routine below resolves a
/// shared hash by comparing the keys themselves, so a collision costs
/// work, never a wrong answer.
///
/// The ASCII flag rides the same loop: `high` accumulates every word and
/// one test at the end reads its `0x80` bits, so there is no branch per
/// word. [`ascii_key_hash`] is what needs it.
fn key_hash_checked(key: &[u8]) -> (u64, bool) {
    const PRIME: u64 = 0x9e37_79b9_7f4a_7c15;
    const HIGH_BITS: u64 = 0x8080_8080_8080_8080;
    let mut acc = 0xcbf2_9ce4_8422_2325 ^ (key.len() as u64);
    let mut high = 0u64;
    let mut chunks = key.chunks_exact(8);
    for chunk in &mut chunks {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(chunk);
        let word = u64::from_le_bytes(bytes);
        high |= word;
        acc = (acc ^ word).wrapping_mul(PRIME).rotate_left(31);
    }
    let tail = chunks.remainder();
    if !tail.is_empty() {
        let mut bytes = [0u8; 8];
        bytes[..tail.len()].copy_from_slice(tail);
        let word = u64::from_le_bytes(bytes);
        high |= word;
        acc = (acc ^ word).wrapping_mul(PRIME).rotate_left(31);
    }
    // splitmix64 finalizer: without it the low bits carry too little of
    // the input, and `& mask` would cluster short keys into one run.
    acc ^= acc >> 33;
    acc = acc.wrapping_mul(0xff51_afd7_ed55_8ccd);
    acc ^= acc >> 33;
    acc = acc.wrapping_mul(0xc4ce_b9fe_1a85_ec53);
    (acc ^ (acc >> 33), high & HIGH_BITS == 0)
}

/// A 64-bit hash of a key, for grouping candidates cheaply.
pub fn key_hash(key: &[u8]) -> u64 {
    key_hash_checked(key).0
}

/// The hash of a key's *raw source span*, or `None` if the span is not
/// pure ASCII.
///
/// A JSON key whose span carries no escape decodes to its own bytes, so
/// hashing the span directly skips `JsonString::as_str`'s two extra scans
/// (closing quote, then backslash) and its UTF-8 validation, plus the
/// `Cow` around the result. On `wide/10mb` that decode is most of what the
/// probe costs per key once the walk itself is gone (#1514).
///
/// The ASCII test is what makes the substitution *safe*, not just fast.
/// Two guarantees have to hold, and ASCII gives both: an ASCII span is
/// valid UTF-8, so [`DocumentValue::key_string`] would have answered
/// `Some` with these exact bytes -- keeping the keyed/unkeyed split
/// [`census`] counts on identical -- and equal decoded keys still hash
/// equal, because a non-ASCII or escaped key takes the `key_string`
/// fallback and can never decode to the same bytes as an ASCII span
/// without being that span. It is free: [`key_hash_checked`] already
/// computes it.
fn ascii_key_hash(key: &[u8]) -> Option<u64> {
    let (hash, ascii) = key_hash_checked(key);
    ascii.then_some(hash)
}

/// The hash a field's key compares under, or `None` when the key has no
/// reliable identity: a JSON escape that will not decode, or -- since
/// #1678 -- a YAML scalar key with the same problem.
///
/// Tries the raw span first (see [`ascii_key_hash`]) -- the #1514 fast path
/// that skips decoding entirely for the common escape-free ASCII key, which
/// [`DocumentValue::string_decode_error`] cannot answer for cheaply: its
/// only implementation (`StandardJson`) resolves through the same full
/// `as_str()` decode `key_string()` does, so checking it *before* the raw
/// span would pay that decode on every key regardless of whether the fast
/// path could have answered for free -- confirmed by CI's perf guard on
/// `wide_keys_unsorted` (+10-12%) when this was tried in that order.
///
/// Once off that fast path (an escape, non-ASCII bytes, or no raw span at
/// all -- YAML never has one), asks
/// [`decoded_key_str`](DocumentValue::decoded_key_str), which answers both
/// halves of the old `string_decode_error()`-then-`key_string()` pair from
/// one decode. It preserves that pair's *order*, which is what matters
/// here: YAML's `key_string()` override never returns `None` at all (#222
/// -- a complex or undecodable key stringifies to `""` rather than being
/// dropped), so a YAML decode-failure key would otherwise hash its `""`
/// fallback like a real key and silently collapse with any other
/// undecodable key in the same object under `collapse: true` (#1385's
/// "never a duplicate" rule exists precisely to prevent that). `Err` and
/// `Ok(None)` both mean "no reliable identity" and both map to `None`,
/// exactly as the two separate checks did.
///
/// The fused call goes *after* the raw-span probe, never before it: the
/// +10-12% above is the cost of reaching any decode ahead of that fast
/// path, and `decoded_key_str` is a decode. Below it, the saving is real
/// and is YAML's in particular -- YAML has no `key_raw_unescaped`
/// override, so every YAML key hash lands here and used to pay two full
/// `YamlString` decodes (#965 item 10, the same redundancy
/// [`key_display_string_kind`] shed).
pub(crate) fn key_hash_of<V: DocumentValue>(key: &V) -> Option<u64> {
    if let Some(raw) = key.key_raw_unescaped() {
        if let Some(hash) = ascii_key_hash(raw) {
            return Some(hash);
        }
    }
    decoded_key_hash(key)
}

/// The hash of a key's decoded spelling, or `None` when it has no reliable
/// identity -- [`key_hash_of`] past its raw-span fast path.
fn decoded_key_hash<V: DocumentValue>(key: &V) -> Option<u64> {
    if key.key_is_complex() {
        return None;
    }
    key.decoded_key_str()
        .ok()
        .flatten()
        .map(|key| key_hash(key.as_bytes()))
}

/// [`key_hash_of`] and [`DocumentValue::text_end`] together, for a key-only
/// walk that checks the `:` after each key (#3343).
///
/// On the escape-free ASCII key the hash's raw span already ends at the
/// closing quote, so the key's end is known without the second quote scan
/// `text_end` would make. A non-ASCII key whose span is still escape-free
/// keeps that end and goes straight to the decoded hash, skipping the raw-span
/// attempt [`key_hash_of`] would repeat. Anything else -- an escape, no raw
/// span, an unterminated string -- answers exactly what the two separate calls
/// would have.
#[inline]
pub(crate) fn key_hash_and_end_of<V: DocumentValue>(key: &V) -> (Option<u64>, Option<usize>) {
    match key.key_raw_unescaped_with_end() {
        Some((raw, end)) => match ascii_key_hash(raw) {
            Some(hash) => (Some(hash), Some(end)),
            None => (decoded_key_hash(key), Some(end)),
        },
        None => (key_hash_of(key), key.text_end()),
    }
}

/// The hash a collection key carries when it reads as the empty text yq gives it (#7292): the one
/// definition, shared by [`collapse_key_hash_of`] and `hash_walk`.
fn empty_text_hash() -> u64 {
    key_hash(b"")
}

/// [`key_hash_of`] for a walk that collapses a repeated key the way yq's `.[]` does (#7292): with
/// `as_empty` set, a collection key hashes as the empty text it has there
/// ([`DocumentValue::key_collapses_as_empty`]), so it joins a collapse with every other
/// collection key and with a plain `""` key.
///
/// `as_empty` is `EvalSemantics::ITERATION_COLLAPSES_COLLECTION_KEYS`, so only yq's `.[]` walks
/// set it. [`key_hash_of`] stays what it was for every other caller, and for jq mode, where two
/// collection keys are not a repeated key (#1740). The extra test runs only after the ordinary
/// hash answered `None`, so a format whose keys are all strings never pays for it.
#[inline]
pub(crate) fn collapse_key_hash_of<V: DocumentValue>(key: &V, as_empty: bool) -> Option<u64> {
    key_hash_of(key).or_else(|| (as_empty && key.key_collapses_as_empty()).then(|| key_hash(b"")))
}

/// The name `key` collapses under for a duplicate-key collapse walk (#7292, #7354): its decoded
/// spelling for an ordinary key, `""` for a collection key when `collections_as_empty` is set, and
/// `None` for any key with no collapsing identity (a non-collapsing complex key such as an alias
/// naming a collection, or an undecodable key, #1385, #1740).
///
/// Mirrors [`collapse_key_hash_of`] key for key, so a key that never hashed into a collapse cannot
/// join one later when another key in the same mapping repeats.
#[inline]
fn collapse_key_str<V: DocumentValue>(key: &V, collections_as_empty: bool) -> Option<Cow<'_, str>> {
    if key.key_is_complex() {
        return (collections_as_empty && key.key_collapses_as_empty()).then_some(Cow::Borrowed(""));
    }
    key.decoded_key_str().ok().flatten()
}

/// Whether this key is one the format's *grammar* never allowed -- a bare
/// `123` or `invalid` where JSON demands a string (#1194).
///
/// The one definition of the #1194 key predicate, because it has to make a
/// distinction that is easy to get wrong in only one of two places: a key
/// that fails to *decode* also fails to stringify, but it is #1247's fault
/// with the opposite answer -- sometimes deliberately preserved verbatim,
/// per #1385's "a key that will not decode is never a duplicate". Testing
/// `key_string().is_none()` alone reports an invalid escape as `expected
/// string key`: the wrong cause, at the wrong severity.
///
/// `false` for every format whose parser validates, whose keys all
/// stringify (issue #222 requires an override to answer `Some("")` rather
/// than `None` for a key with no scalar form), so this costs YAML one
/// predicate on a branch it never takes.
///
/// This *is* [`decoded_key_str`](DocumentValue::decoded_key_str)'s middle
/// outcome, so it asks for it directly rather than reconstructing it from
/// two accessors: `Ok(None)` is defined as "the grammar never allowed this
/// key", `Err` is #1247's decode failure, and `Ok(Some(_))` is an ordinary
/// key. That is the same predicate the earlier
/// `key_string().is_none() && string_decode_error().is_none()` computed --
/// whenever `key_string()` is `Some`, the conjunction is already `false`
/// regardless of the other call -- and it is one decode on *every* input
/// rather than #1677's one-or-two, since the malformed path no longer
/// needs a second, separate `as_str()` to confirm the cause.
pub(crate) fn key_is_malformed<V: DocumentValue>(key: &V) -> bool {
    matches!(key.decoded_key_str(), Ok(None))
}

/// The string to show for a key, substituting a best-effort fallback when
/// the key is malformed only because its bytes won't *decode* (#1642).
///
/// Never for a key the format's grammar rejects outright (#1194), which
/// `key_is_malformed` still catches and which still must raise. `None`
/// here means the caller should raise -- exactly the #1194 case.
/// The substituted fallback is a **display-only** value: it must never
/// feed back into an identity or hashing decision (`key_hash_of`,
/// `key_string()` itself, `collapse_repeated`/`DistinctKeyCursors`'s
/// dedup), because two different decode-failure keys can produce the same
/// fallback spelling and must still never be treated as duplicates of one
/// another (#1385). A caller that keys a *map* by this string (rather than
/// just displaying it) needs to know when that risk applies -- see
/// `key_display_string_kind` and `DisplayKeyGuard`.
///
/// `pub`, not `pub(crate)`: `succinctly-cli`'s `yq_runner.rs` (a separate
/// binary crate) needs the same key-display logic for its own
/// `--input-format json` materializer, and must not re-derive it.
pub fn key_display_string<V: DocumentValue>(key: &V) -> Option<Cow<'_, str>> {
    key_display_string_kind(key).map(|(key, _is_fallback)| key)
}

/// [`key_display_string`], plus whether the string is the decode-failure
/// **fallback** spelling (`true`) rather than a genuine decode (`false`).
///
/// The decode failure must beat the stringification, not the other way
/// round: YAML's `key_string()` override never returns `None` at all (#222
/// -- a complex or undecodable key stringifies to `""` rather than being
/// dropped), so consulting it first would make every YAML decode-failure
/// key silently report `is_fallback = false`, indistinguishable from a
/// genuine key spelled `""`.
///
/// That ordering is no longer written here. It is
/// [`DocumentValue::decoded_key_str`]'s contract -- one call, which returns
/// the failure and the decoded key from a single decode instead of paying
/// for two independent decodes of the same bytes on every well-formed key
/// (#965 item 10). Callers that want the ordering right cannot now get it
/// wrong by writing the two calls in the wrong sequence, because there is
/// only one call.
pub(crate) fn key_display_string_kind<V: DocumentValue>(key: &V) -> Option<(Cow<'_, str>, bool)> {
    match key.decoded_key_str() {
        Err(_reason) => {
            let fallback = key
                .key_raw_source_span()
                .map_or(Cow::Borrowed(""), String::from_utf8_lossy);
            Some((fallback, true))
        }
        Ok(decoded) => decoded.map(|key| (key, false)),
    }
}

/// A map [`DisplayKeyGuard::check`] can ask whether a key is already present:
/// an object under construction ([`FieldMap`](super::value::FieldMap), #7260)
/// or a plain `IndexMap` ledger.
pub trait KeyedMap {
    /// Whether `key` is present.
    fn has_key(&self, key: &str) -> bool;
}

impl<T, S: core::hash::BuildHasher> KeyedMap for IndexMap<String, T, S> {
    #[inline]
    fn has_key(&self, key: &str) -> bool {
        self.contains_key(key)
    }
}

impl<T> KeyedMap for super::value::FieldMap<T> {
    #[inline]
    fn has_key(&self, key: &str) -> bool {
        self.contains_key(key)
    }
}

/// Guards a display-keyed `IndexMap` (`to_owned`/`materialize`, #1642)
/// against silently merging two keys that `key_display_string_kind`'s own
/// contract forbids treating as the same key.
///
/// A decode-failure key's fallback spelling can collide with another
/// decode-failure key's, or with an unrelated key that happens to decode to
/// the identical text. An `IndexMap<String, _>` has no way to hold two
/// entries under one string, so letting that insert happen the ordinary way
/// silently drops the earlier value -- quieter data loss than #1247's
/// original raise, which this fix relaxed but must not replace with a worse
/// failure mode.
///
/// An *ordinary* repeated key -- neither side a decode-failure fallback --
/// still overwrites without complaint here, matching jq's normal
/// last-key-wins duplicate handling; only a fallback spelling on either
/// side of the collision is refused.
///
/// `pub`, not `pub(crate)`: `succinctly-cli`'s `yq_runner.rs` (a separate
/// binary crate) constructs one per object via [`resolve_display_key`], same
/// reasoning [`key_display_string`] itself documents for why it is `pub`.
#[derive(Default)]
pub struct DisplayKeyGuard {
    fallback_keys: Vec<String>,
}

impl DisplayKeyGuard {
    /// Checks `key` (with the `is_fallback` flag from
    /// [`DocumentValue::display_key_kind`], which YAML overrides to flag a
    /// complex key too, #1749/#2519) against every
    /// key already present in `map` and every fallback key this guard has
    /// already approved. Returns `true` when it is safe to insert (a fresh
    /// key, or an ordinary repeat); `false` when inserting would silently
    /// collapse two keys that must stay distinct, in which case the caller
    /// should raise instead.
    ///
    pub fn check<M: KeyedMap + ?Sized>(&mut self, map: &M, key: &str, is_fallback: bool) -> bool {
        // The fallback test first: with no fallback key on either side (the
        // ordinary case) it is false without hashing `key` at all (#3478).
        let collides = (is_fallback || self.fallback_keys.iter().any(|seen| seen.as_str() == key))
            && map.has_key(key);
        if !collides && is_fallback {
            self.fallback_keys.push(String::from(key));
        }
        !collides
    }
}

/// The full display-key resolution sequence a `to_owned`-shaped materializer
/// needs for one field, in one call.
///
/// Gets the display spelling (`None` when the key does not stringify at all
/// -- #1194's territory, the caller's own job to handle), guards it against
/// a colliding decode-failure fallback (#1642), and raises
/// [`EvalError::colliding_display_key`] instead of allowing a silent
/// overwrite -- #1385 forbids treating two colliding keys as the same one,
/// but a display-keyed map has no way to hold both, so this is what
/// `to_owned`/`materialize` raise instead of silently dropping one of them.
///
/// Shared by `eval_generic.rs`'s three `to_owned*_at_depth` conversions,
/// its validate-only `push_generic_document_validation_error` (#1645),
/// `lazy.rs`'s `cursor_to_owned_at_depth`, and `succinctly-cli`'s
/// `yq_runner.rs` `--input-format json` bridge (`pub` for that reason,
/// same as [`DisplayKeyGuard`] and [`key_display_string`] before it) -- one
/// definition rather than a sixth hand-copied guard-and-raise sequence.
pub fn resolve_display_key<S: EvalSemantics, V: DocumentValue, M: KeyedMap + ?Sized>(
    key: &V,
    map: &M,
    guard: &mut DisplayKeyGuard,
) -> Result<Option<String>, EvalError> {
    // `display_key_kind` / `display_key_kind_checked`, not `key_display_string_kind`: only a map
    // build needs a YAML complex key flagged as a fallback (#2519) -- see the trait method for why
    // the read-only walks keep the narrower flag. Under `S::RAISE_ON_UNDECODABLE_KEY` (yq mode,
    // #8511), a decode failure raises instead of substituting a fallback spelling.
    let (key, is_fallback) = if S::RAISE_ON_UNDECODABLE_KEY {
        match key.display_key_kind_checked() {
            Ok(Some(pair)) => pair,
            Ok(None) => return Ok(None),
            Err(reason) => return Err(EvalError::decode_failure(reason)),
        }
    } else {
        let Some(pair) = key.display_key_kind() else {
            return Ok(None);
        };
        pair
    };
    let key = key.into_owned();
    if !guard.check(map, &key, is_fallback) {
        return Err(EvalError::colliding_display_key(&key));
    }
    Ok(Some(key))
}

/// [`resolve_display_key`] returning a [`super::value::SharableString`] so short unescaped keys
/// (`<= 23` bytes on 64-bit) stay inline without allocating a `String`.
#[inline]
pub fn resolve_display_key_shared<S: EvalSemantics, V: DocumentValue, M: KeyedMap + ?Sized>(
    key: &V,
    map: &M,
    guard: &mut DisplayKeyGuard,
) -> Result<Option<super::value::SharableString>, EvalError> {
    let (key, is_fallback) = if S::RAISE_ON_UNDECODABLE_KEY {
        match key.display_key_kind_checked() {
            Ok(Some(pair)) => pair,
            Ok(None) => return Ok(None),
            Err(reason) => return Err(EvalError::decode_failure(reason)),
        }
    } else {
        let Some(pair) = key.display_key_kind() else {
            return Ok(None);
        };
        pair
    };
    if !guard.check(map, &key, is_fallback) {
        return Err(EvalError::colliding_display_key(&key));
    }
    Ok(Some(super::value::SharableString::from(key)))
}

/// Whether an object field's key is preceded by the delimiter its position
/// requires: nothing if `is_first`, exactly one `,` otherwise (#1677).
///
/// Reuses `key`'s own decode (`text_start`) rather than a fresh cursor
/// lookup, so a caller that has already resolved the key -- every call
/// site here has -- pays nothing extra. Answers `true` when the key has no
/// resolvable text start (a format with no delimiter concept, or a key
/// this document's own grammar never allowed and #1194's separate check
/// already refuses).
///
/// Generic over `F: DocumentFields` rather than a `DocumentValue`/
/// `DocumentCursor` pair: `DocumentFields` doesn't itself bind `Self::Cursor`
/// to `Self::Value::Cursor`, so a caller generic only over `F` (`census`,
/// `checked_len`, [`DistinctKeyCursors`], `effective_fields_checked`) has no
/// way to name that equality -- naming `F` instead sidesteps needing it,
/// since `key`/`key_cursor` are each used only through their own trait.
///
/// `pub`, not `pub(crate)` (#1975): `src/bin/succinctly` is a separate crate
/// from this library, and its own `to_owned_canonicalizing_numbers_at_depth`
/// (the `--input-format json --slurp`/`--eval-all`/`--inplace` DOM bridge)
/// needed this exact check -- it had neither this nor
/// [`value_delimiter_ok`] at all, unlike its `eval_generic::to_owned_at_depth`
/// sibling it otherwise mirrors.
pub fn key_delimiter_ok<F: DocumentFields>(
    key: &F::Value,
    key_cursor: &F::Cursor,
    is_first: bool,
) -> bool {
    match key.text_start() {
        Some(pos) => {
            key_cursor.preceding_delimiter_ok(pos, if is_first { None } else { Some(b',') })
        }
        None => true,
    }
}

/// Whether an object field's value is preceded by exactly one `:` (#1677).
///
/// Reuses `value`'s own decode (`text_start`) when the caller already has
/// one -- a full [`DocumentFields::uncons`] walk resolves it regardless, so
/// this is free for every caller of this function. A key-only walk that has
/// not resolved a value at all should use `key_only_value_delimiter_ok`
/// instead (private to this crate, unlike this function, since every
/// caller of it lives here), which never touches the value cursor.
pub fn value_delimiter_ok<F: DocumentFields>(
    value: Option<&F::Value>,
    value_cursor: &F::Cursor,
) -> bool {
    if !<F::Cursor as DocumentCursor>::HAS_DELIMITER_CHECKS {
        return true;
    }
    let pos = value
        .and_then(DocumentValue::text_start)
        .or_else(|| value_cursor.text_position());
    match pos {
        Some(pos) => value_cursor.preceding_delimiter_ok(pos, Some(b':')),
        None => true,
    }
}

/// Whether a trailing stray `,` (`[1,]`, `{"a":1,}`) sits between a
/// container's *last real child* (`last_cursor`) and `close_char` -- #2243.
///
/// Moved here from a private copy in `eval_generic.rs` (#2262) so
/// `eval::to_owned_at_depth`, `eval_generic`'s own cursor-carrying and
/// cursor-less `to_owned_at_depth` pair, and `src/bin/succinctly`'s
/// `yq_runner::to_owned_canonicalizing_numbers_at_depth` (a separate crate,
/// hence `pub` rather than `pub(crate)`, matching [`key_delimiter_ok`]'s own
/// reasoning) all share one definition instead of drifting into four
/// hand-copied ones.
///
/// Takes only the cursor, not an already-resolved value. A container child
/// ([`DocumentValue::scalar_text_end`] answers `None` for one) is asked
/// [`DocumentCursor::container_text_end`] instead, a scan of that container that this
/// check pays for the last child only (#5654); `is_container()` is cheap and already required
/// by every [`DocumentCursor`] impl, so a container is told apart without decoding its value.
///
/// `None` from either remaining half of the lookup -- no resolvable start
/// position, or no derivable end position -- answers
/// `true` (nothing to flag), the same "can't determine, skip" convention
/// every sibling gap check in this module already follows.
pub fn trailing_element_gap_ok<C: DocumentCursor>(last_cursor: &C, close_char: u8) -> bool {
    if !C::HAS_DELIMITER_CHECKS {
        return true;
    }
    if last_cursor.is_container() {
        // #5654: junk after a container that is the last child (`[[1]@]`).
        return match last_cursor.container_text_end() {
            Some(end) => last_cursor.trailing_element_gap_ok(end, close_char),
            None => true,
        };
    }
    match last_cursor.text_position() {
        // An empty container (`{}`, `[]`) is not `is_container()` above, and no scalar either:
        // its end is the same scan (#5654, `[{}@]`).
        Some(start) => match last_cursor
            .value()
            .scalar_text_end(start)
            .or_else(|| last_cursor.container_text_end())
        {
            Some(end) => last_cursor.trailing_element_gap_ok(end, close_char),
            None => !last_cursor.number_glued_junk(start),
        },
        None => true,
    }
}

/// The whole post-loop tail check for a container walk that holds only its
/// children, never a cursor for the container itself -- the value-domain
/// half of #1803's extraction.
///
/// `last_child` is the last real child's own cursor, or `None` when the
/// walk produced no child at all. Raises on a stray `,` *after* a real last
/// child (`{"a":1,}` / `[1,]`, #2243/#2262).
///
/// # What it deliberately does not check
///
/// #2211's [`DocumentCursor::container_gap_ok`] -- a stray `,` with *no*
/// real child (`{,}` / `[,]`) -- needs the container's own cursor to find
/// its opening bracket. A caller that only ever receives a bare
/// `value: &V` never has one, and once the child list is exhausted there is
/// no way to reconstruct it. That shape stays unchecked on this path; a
/// caller that *does* hold a container cursor must use
/// [`container_tail_gap_ok`] instead, which closes it.
pub fn child_tail_gap_ok<C: DocumentCursor>(
    last_child: Option<&C>,
    close_char: u8,
) -> Result<(), EvalError> {
    match last_child {
        Some(last) if !trailing_element_gap_ok(last, close_char) => {
            Err(last.malformed_delimiter_error())
        }
        _ => Ok(()),
    }
}

/// The whole post-loop tail check for a container walk that *does* hold the
/// container's own cursor -- the cursor-domain half of #1803's extraction,
/// and strictly stronger than [`child_tail_gap_ok`].
///
/// Splits on whether the walk produced a real child at all, because the two
/// cases need different evidence and neither subsumes the other:
///
/// - **No child** -- [`DocumentCursor::container_gap_ok`] against the
///   container, which is the only thing that can tell a genuine `{}`/`[]`
///   apart from a stray `,` with nothing in it (`{,}` / `[,]`, #2211).
/// - **At least one child** -- delegates to [`child_tail_gap_ok`], the exact
///   same [`trailing_element_gap_ok`] check against that last child, for a
///   stray `,` after it (`{"a":1,}` / `[1,]`, #2243).
///
/// The two branches raise from different cursors (`container` vs. the last
/// child), which only matters if their `malformed_delimiter_error()`s could
/// differ -- for JSON, both read `self.text`, the same whole-document slice
/// regardless of which node's cursor calls it, so the two are
/// byte-identical; YAML never reaches either raise (`container_gap_ok`/
/// `trailing_element_gap_ok` are `true`-returning defaults there).
pub fn container_tail_gap_ok<C: DocumentCursor>(
    container: &C,
    last_child: Option<&C>,
    close_char: u8,
) -> Result<(), EvalError> {
    match last_child {
        None => {
            if container.container_gap_ok(close_char) {
                Ok(())
            } else {
                Err(container.malformed_delimiter_error())
            }
        }
        Some(_) => child_tail_gap_ok(last_child, close_char),
    }
}

/// The post-loop tail check for a container walk that only *sometimes* holds
/// the container's own cursor.
///
/// Used by `eval::to_owned_at_depth`, `eval_generic::to_owned_at_depth`,
/// and the generic comment-preserving materializer. Their bare-value entry
/// points genuinely may lack a container cursor (#2846): `DocumentValue`
/// offers no recovery operation, and JSON's field/element lists retain
/// only an optional child cursor, losing all source position for an empty
/// container. Their recursive container calls retain the child cursor
/// already resolved at the parent (#2358/#2403). Scalar fallbacks may lack
/// a cursor at any depth, but do not call this helper.
///
/// The yq runner's `to_owned_canonicalizing_numbers_at_depth` is different:
/// Its callers already hold root cursors; #2781 narrowed its parameter
/// to a bare reference, and it always passes `Some` here.
/// Delegates to [`container_tail_gap_ok`] when a cursor is available
/// (closing #2211's `{,}`/`[,]` check), or [`child_tail_gap_ok`]'s weaker
/// fallback when it is not. The latter cannot reject an empty malformed
/// container; callers that hold a cursor must retain it through the walk.
///
/// Extracted (#2403 review) after the identical 4-line `match cursor { ... }`
/// was hand-copied into three separate files -- one call this instead of a
/// fourth (or fifth) copy.
pub fn tail_gap_ok<C: DocumentCursor>(
    cursor: Option<&C>,
    last_child: Option<&C>,
    close_char: u8,
) -> Result<(), EvalError> {
    match cursor {
        Some(c) => container_tail_gap_ok(c, last_child, close_char),
        None => child_tail_gap_ok(last_child, close_char),
    }
}

/// [`container_tail_gap_ok`]'s zero-child half alone, for a **dispatch
/// site** that holds the container's own cursor but hands the walk itself
/// off to a helper that only ever sees children -- #2594.
///
/// Every shared object walk in this module (`census`, `checked_len`, both
/// private, [`effective_keys`], [`DocumentFields::contains_checked`],
/// [`effective_fields_checked`]) takes `&F` and nothing else, so none of
/// them can reach the container to tell a genuine `{}` from a stray `,`
/// with no member at all (`{,}`). Widening all of them would mean a new
/// parameter on each; their *callers* in the evaluator already carry
/// `cursor: Option<V::Cursor>` beside the value for unrelated reasons
/// (type-name diagnostics), so the check goes there instead, once per
/// dispatch rather than once per member.
///
/// `Ok(())` whenever the walk found a member (the container is genuinely
/// non-empty, and the *trailing*-comma shape `{"a":1,}` is what those
/// walks already check for themselves) or the caller has no cursor (the
/// true top level -- the documented gap [`tail_gap_ok`] describes).
///
/// **Call this from the arm that is about to walk the container, never from
/// the top of the dispatch function it lives in.** `empty`, `true and true`
/// and the rest of #2173's closed terms dispatch through `eval_single`/
/// `eval_builtin` too, and a closed term must answer exactly as `empty`
/// does on every document, malformed ones included -- reading no member is
/// what makes it closed, so the check belongs where a member is about to
/// be read. `test_ambient_validation_agrees_with_bridge_2476` pins that
/// against `empty` itself, and a guard hoisted to the top of either
/// function fails it.
///
/// The raise is the container's own `malformed_delimiter_error()`, which
/// for JSON re-runs the strict validator over the whole document -- so the
/// message is byte-identical to the one `.` already produces for the same
/// input rather than a second spelling of it. It carries the
/// always-uncatchable tag (#2286), so `.a?` on `{,}` raises too, matching
/// real jq, which cannot parse the document for *any* filter.
///
/// Free for every format but JSON: [`DocumentCursor::container_gap_ok`] is
/// a `true`-returning default everywhere else, since they validate while
/// parsing.
pub fn empty_fields_tail_gap_ok<F: DocumentFields>(
    fields: &F,
    container: Option<&F::Cursor>,
) -> Result<(), EvalError> {
    match container {
        Some(c) if fields.is_empty() => container_tail_gap_ok::<F::Cursor>(c, None, b'}'),
        _ => Ok(()),
    }
}

/// [`empty_fields_tail_gap_ok`]'s array twin -- the zero-*element* stray
/// comma (`[,]`, #2594).
///
/// For a dispatch site holding the array's own cursor while
/// [`DocumentElements::len_checked`],
/// [`DocumentElements::collect_cursors_checked`] and `LazySource::Elements`
/// walk only its (zero) elements. Same contract as
/// [`empty_fields_tail_gap_ok`], including the rule that it is called from
/// the arm about to walk, never from the top of the dispatch function.
pub fn empty_elements_tail_gap_ok<E: DocumentElements>(
    elements: &E,
    container: Option<&E::Cursor>,
) -> Result<(), EvalError> {
    match container {
        Some(c) if elements.is_empty() => container_tail_gap_ok::<E::Cursor>(c, None, b']'),
        _ => Ok(()),
    }
}

/// [`trailing_element_gap_ok`], for a key-only object walk that has
/// tracked only the last field's *key* cursor (`census`, `checked_len`,
/// `contains_checked`'s exhaustion path, [`DistinctKeyCursors`]'s own
/// field of the same name) rather than its value.
///
/// `last_key_cursor` is `None` for an empty object or a walk that never
/// reached a true last key; either way this answers `true` -- nothing to
/// flag, the same "can't determine, skip" convention every sibling gap
/// check in this module follows. Otherwise hops to the key's value via
/// `next_sibling()` -- an O(1) BP hop mirroring how every
/// [`DocumentFields::uncons`] impl already derives a field's value cursor
/// from its key cursor -- and defers to [`trailing_element_gap_ok`],
/// inheriting its own container-typed-last-child residual gap (#2243).
///
/// Four call sites duplicated this exact hop-then-check inline before
/// consolidating here (code review, #2307): [`DistinctKeyCursors`]'s own
/// `trailing_gap_ok`, `contains_checked`'s exhaustion path, and `census`/
/// `checked_len`'s post-loop checks below.
pub(crate) fn last_field_trailing_gap_ok<C: DocumentCursor>(
    last_key_cursor: Option<C>,
    close_char: u8,
) -> bool {
    match last_key_cursor.and_then(|c| c.next_sibling()) {
        Some(value_cursor) => trailing_element_gap_ok(&value_cursor, close_char),
        None => true,
    }
}

/// [`value_delimiter_ok`], for a key-only walk (`census`, `checked_len`,
/// [`DistinctKeyCursors`]) that has not resolved a value cursor at all.
///
/// Scans *forward* from the key's own already-known span end
/// (`key.text_end()`) instead of resolving the value's `text_position()`
/// backward from -- doing it the [`value_delimiter_ok`] way here instead
/// measured **+16%** on a 2 MB `wide` `keys_unsorted` query (#1677), well
/// past `scripts/perf-guard.py`'s 5% threshold. This forward-scan version
/// brings `keys`/`keys_unsorted` back to noise level, but `census`'s own
/// walk (`length`, `keys | length`) still measures **~10%** on the same
/// fixture -- accepted deliberately (see
/// [`following_gap_ok`](crate::json::light::following_gap_ok)'s own doc
/// comment for the full reasoning) because the alternative is silently
/// wrong output on this issue's own headline repro.
pub(crate) fn key_only_value_delimiter_ok<F: DocumentFields>(
    key: &F::Value,
    key_cursor: &F::Cursor,
) -> bool {
    match key.text_end() {
        Some(key_end) => key_cursor.following_colon_ok(key_end),
        None => true,
    }
}

/// [`key_only_value_delimiter_ok`] for a caller that already knows where the
/// key ends (`key_end`, as [`key_hash_and_end_of`] answers it) and so need
/// not scan for it again (#3343).
#[inline]
pub(crate) fn colon_after_key_end_ok<F: DocumentFields>(
    key_end: Option<usize>,
    key_cursor: &F::Cursor,
) -> bool {
    match key_end {
        Some(key_end) => key_cursor.following_colon_ok(key_end),
        None => true,
    }
}

/// Above this many keys, a per-object duplicate-key check stops comparing
/// every pair of key spans.
///
/// What it switches to instead is the caller's own business: a sort of one
/// hash per key (`spans_repeat`, `src/bin/succinctly/jq_runner/object_fields.rs`), or one
/// [`KeyHashes::has_repeat`] table over the collected hashes
/// (`scan_canonical_object_wide`, `src/json/light.rs`, #3333).
///
/// Two independent reasons to keep a pairwise branch at all, one per side of
/// the threshold:
/// - **Below it**, the pairwise loop needs no allocation, and objects in real
///   documents are almost always below it. Both alternatives allocate on
///   their very first use -- the `Vec<u64>` the sort builds, and
///   [`KeyHashes::insert`]'s table -- so without this branch every tiny
///   object would pay a heap allocation for a handful of keys.
/// - **Above it**, the pairwise loop is quadratic, which is not a tuning
///   question but a correctness-of-scale one: on a 10 MB document whose root
///   object is wide, leaving it unbounded measured 1240% slower than not
///   collapsing at all.
///
/// One definition, shared (#2608 review). It was two -- this value and the
/// fingerprint below were duplicated between `jq_runner.rs` and
/// `light.rs` with a comment on each telling the reader to check the other
/// by hand, which is exactly the "duplicated predicates diverge silently"
/// hazard `CLAUDE.md` records from #106. The dependency only runs one way
/// (`light.rs` is library code and cannot reference a `bin` target's
/// private items), so the shared definition lives here, beside the
/// [`KeyHashes`] both sites already share.
pub const PAIRWISE_SPAN_SCAN_LIMIT: usize = 16;

/// A cheap discriminator for a key's **raw quoted source span**.
///
/// The input is the opening `"`, the undecoded content bytes, and the
/// closing `"`; the output packs that span's length plus its first and last
/// content bytes into one word.
///
/// That input contract is the whole of it, and both callers satisfy it
/// verbatim: `jq_runner/object_fields.rs`'s `PreparedField::raw` ("the key's raw source
/// span, quotes included") and `light.rs`'s `bytes[i..after_key]` slice of
/// the span its own `scan_json_string_span` just accepted.
/// Nothing is decoded, so an escaped and an unescaped spelling of the same
/// key fingerprint differently -- which is sound because a *distinct*
/// fingerprint is the only thing this function is ever allowed to prove
/// (see below), never an equal one.
///
/// Degenerate spans fold into the length term: `""` (`n == 2`) has no
/// content byte and both slots read `0`; `"a"` (`n == 3`) has one, so only
/// `last` does. A span shorter than `""` cannot reach here -- both callers
/// pass a span a string scan already closed.
///
/// **Distinct fingerprints prove distinct keys**, and that is the only
/// direction either pairwise scan relies on: it compares these words first
/// and falls back to comparing the spans themselves when two collide. Keys
/// within one object almost always differ in length or in their first byte,
/// which makes the byte comparison rare enough to disappear from the profile
/// -- comparing the spans directly instead measured ~3% of `sjq '.'` on a
/// 10 MB document.
#[inline]
#[must_use]
pub fn key_span_fingerprint(quoted: &[u8]) -> u64 {
    let n = quoted.len();
    let first = if n > 2 { quoted[1] } else { 0 };
    let last = if n > 3 { quoted[n - 2] } else { 0 };
    ((n as u64) << 16) | ((first as u64) << 8) | last as u64
}

/// An open-addressed set of key hashes: "have I seen this one?" answered
/// as a walk goes, without holding the keys.
///
/// **Only for a caller that cannot sort.** Every batch site here hashes
/// into a `Vec<u64>` and sorts (or, for `census`, sorts only what a bitset
/// prefilter could not clear -- `repeated_hashes`) instead, because a sort
/// streams and a table does not: at 7.1M keys the table is 134 MB, and on a
/// 7950X -- 32 MB of L3 per CCD -- that cost 24% on the identity path where
/// the sort cost nothing. An M4 Pro absorbed it and preferred the table, which is the
/// architecture split CLAUDE.md warns memory-bound results carry. The one
/// caller that keeps it is [`DistinctKeyCursors`], which must answer per
/// key as it streams and has nothing to sort yet.
///
/// The table holds hashes only -- 8 bytes per slot, never a key -- so it
/// can grow by rehashing what it already has, which is what a streaming
/// caller with no count up front needs.
///
/// [`insert`](Self::insert) is deliberately **conservative**: it reports a
/// repeat when two keys merely share a 64-bit hash, which for distinct
/// keys happens about `n^2 / 2^64` of the time. Every caller resolves a
/// reported repeat against the keys themselves, so a false report costs
/// one exact pass and still answers correctly.
#[derive(Clone)]
pub struct KeyHashes {
    /// Open-addressed slots. `0` marks an empty slot, so a key hashing to
    /// zero is stored as `1` -- folding two hash values together, which
    /// the exact resolution above already tolerates.
    ///
    /// Empty until the first insertion, so a caller that constructs one
    /// per object and never uses it -- yq, where `collapse` is false --
    /// allocates nothing.
    slots: Vec<u64>,
    mask: usize,
    len: usize,
}

impl KeyHashes {
    /// Smallest table built, in slots. Below this the pairwise scans the
    /// callers keep for small objects are cheaper anyway.
    const MIN_SLOTS: usize = 16;

    /// Largest table built, in slots -- 8 MiB (#1588).
    ///
    /// Above this width the table is simply the wrong shape, and no tuning
    /// of its *fill* can fix that. Measured directly (`examples/
    /// keyhashes_rss.rs`, Apple M5 Max, peak RSS of a process that does
    /// nothing else), growing from empty costs **twice** the final table,
    /// because macOS keeps every intermediate's pages resident after it is
    /// freed rather than reusing them for the next, larger one:
    ///
    /// | keys | grow from empty | one grow | pre-sized exactly | `Vec` + sort |
    /// |---|---|---|---|---|
    /// | 629,881 | 17.7 MiB | 13.6 | 9.6 | **8.6** |
    /// | 5,635,780 | 129.8 MiB | 97.6 | 65.7 | **46.8** |
    /// | 7,100,000 | 257.8 MiB | 193.6 | 129.7 | **57.9** |
    ///
    /// That is 24-38 bytes per key against the batch paths' 8.3 -- `Vec`
    /// growth reallocs, which extends in place, so it retains nothing and
    /// pays no copy. #1967 already took the fill from 1/2 to 3/4, which is
    /// as far as fill alone reaches; the remaining factor is the doubling
    /// itself plus power-of-two rounding (7.1M keys sit just past `2^23`'s
    /// three-quarter mark, so the table is `2^24`).
    ///
    /// So the table stops here and [`DistinctKeyCursors`] settles a wider
    /// object exactly, once, in the batch shape instead -- see
    /// [`object_keys_repeat`] and `next`'s own saturation arm. The ceiling
    /// bounds the table's contribution to 8 MiB live plus at most 8 MiB of
    /// retained intermediates, for an object of *any* width.
    ///
    /// **Above the ceiling this is faster on x86 at every width, and costs
    /// one row on ARM.** Settling costs a walk plus a sort of every hash,
    /// against a saved rehash and the probing for whatever keys remain, so an
    /// object barely wider than the ceiling pays most of the cost for little
    /// of the saving -- and whether that nets out depends on the box.
    /// Measured against `8142a5899` on both pinned boxes, idle,
    /// `codegen-units=1` (#1587), each with a never-saturating `1 << 24`
    /// build in the same run as a codegen-bias holdout; the numbers below
    /// already have that holdout subtracted. `keys_unsorted`:
    ///
    /// | keys | 7950X | M4 Pro | peak RSS |
    /// |---|---|---|---|
    /// | 700,000 (below) | +0.3% | +0.8% | 0% |
    /// | 1,600,000 (2x) | **-8.1%** | **+4.0%** | -43% |
    /// | 3,200,000 (4x) | -14.1% | -1.8% | -45% to -50% |
    /// | 7,100,000 (9x) | -21.3% | -19.6% | -43% to -51% |
    ///
    /// The holdout is not optional: an earlier run of this same comparison
    /// read up to **-6.5% median on paths this change cannot touch**, purely
    /// from code layout differing between two builds. `ab-cli.py --control`
    /// cannot see that -- it compares a binary with itself.
    ///
    /// **The one ARM row is small only because the settle is seeded from the
    /// table** rather than re-deriving what the walk already hashed (see
    /// [`into_hashes`](Self::into_hashes)). Re-walking the whole object
    /// instead measured **+20.5%** there, and still +4.3% at 4x -- the walk
    /// dominates the settle, not the sort, which is why seeding buys back so
    /// much of it.
    ///
    /// That x86 wins where ARM pays is the same architecture split #1514
    /// recorded for table-vs-sort in the first place: a sort streams and a
    /// table does not, so a 7950X's 32 MiB L3 feels the table's size sooner
    /// than an M4 Pro does.
    ///
    /// The band moves with the ceiling rather than shrinking, so this is a
    /// choice about which widths pay: at `1 << 19` the un-seeded form
    /// measured +25% at 763K keys (1.9x that ceiling). `1 << 20` also keeps
    /// `scripts/perf-guard.py` clear -- its pinned `wide_keys_unsorted` row is
    /// 159K short top-level keys, 5x under the 786,432-key saturation point,
    /// so that gate keeps measuring the pure streaming path it was added to
    /// protect. Moving this without re-checking both the headroom and the
    /// band silently re-prices a shape somebody depends on.
    const MAX_SLOTS: usize = 1 << 20;

    /// An empty table that allocates on its first insertion.
    ///
    /// For callers that cannot count their keys up front, and for the ones
    /// that may never insert at all.
    pub fn new() -> Self {
        Self {
            slots: Vec::new(),
            mask: 0,
            len: 0,
        }
    }

    /// A table sized for `keys` insertions without a rehash: capacity is the
    /// next power of two at or above `4 * keys / 3`, matching
    /// [`insert`](Self::insert)'s own three-quarter growth threshold.
    ///
    /// Kept in step with that threshold deliberately (#1588). It used to
    /// round up from `2 * keys` for the old one-half factor, and leaving it
    /// there would have made this constructor allocate a table one power of
    /// two larger than the growth path reaches for the same key count --
    /// 2^21 rather than 2^20 slots at 629,881 keys. That matters because
    /// this is exactly the constructor #1588's "give the table a capacity
    /// hint" direction points at: wiring it up while it disagreed with
    /// `insert` would have silently restored the memory this change removes.
    pub fn with_capacity(keys: usize) -> Self {
        if keys == 0 {
            return Self::new();
        }
        let slots = keys
            .saturating_mul(4)
            .div_ceil(3)
            .next_power_of_two()
            .max(Self::MIN_SLOTS);
        Self {
            slots: vec![0; slots],
            mask: slots - 1,
            len: 0,
        }
    }

    /// Record `hash`, answering whether an equal hash was already present.
    ///
    /// `true` means "these keys may be the same" -- see the type's note on
    /// conservatism.
    pub fn insert(&mut self, hash: u64) -> bool {
        // Grow before inserting so the load factor never exceeds three
        // quarters. It was one half until #1588: linear probing's run
        // lengths do climb past that, but the table also halves, and on a
        // wide object the locality wins outright -- measured on `wide/10mb`
        // (629,881 keys), `keys_unsorted` went 52.8 -> 36.9 MiB peak RSS and
        // *also* 0.106 -> 0.099s. A sweep says 3/4 is the point: 7/8 and
        // 15/16 buy no further memory (the same power-of-two table serves
        // all three at this key count) and only pay more probing, measuring
        // 0.114s and 0.115s respectively.
        //
        // The table also stops growing at `MAX_SLOTS` (#1588); see
        // [`saturated`](Self::saturated) for what a caller does then.
        if (self.len + 1) * 4 > self.slots.len() * 3 {
            if self.slots.len() >= Self::MAX_SLOTS {
                // A saturated table answers conservatively rather than
                // inserting, which is sound (the type reports a *possible*
                // repeat and every caller resolves one exactly) and keeps
                // the probe loop below from ever running out of free slots.
                // `DistinctKeyCursors` checks `saturated()` *before* it
                // probes, so it never reaches this -- it is here so the type
                // stays safe in isolation, not because the tree needs it.
                return true;
            }
            self.grow();
        }
        let hash = Self::fold_hash(hash);
        let mut at = (hash as usize) & self.mask;
        loop {
            match self.slots[at] {
                0 => {
                    self.slots[at] = hash;
                    self.len += 1;
                    return false;
                }
                seen if seen == hash => return true,
                _ => at = (at + 1) & self.mask,
            }
        }
    }

    /// Distinct hashes recorded so far.
    pub fn len(&self) -> usize {
        self.len
    }

    /// `0` is the empty-slot marker, so a key hashing to zero is stored as
    /// `1` -- folding two hash values together, which this type's
    /// conservatism already tolerates.
    ///
    /// **One definition, two call sites** (#1588): [`insert`](Self::insert)
    /// folds on the way in, and [`object_keys_repeat`] folds the hashes it
    /// collects by walking, because the two are mixed in one list once
    /// [`into_hashes`](Self::into_hashes) seeds that walk from a saturated
    /// table. Fold on only one side and a key that hashes to zero is stored
    /// as `1` by the table and compared as `0` from the walk -- so a genuine
    /// duplicate spanning the ceiling is silently missed, which is wrong
    /// output rather than a slow path. Pinned by
    /// `key_hashes_fold_agrees_across_the_seam_1588`.
    const fn fold_hash(hash: u64) -> u64 {
        if hash == 0 {
            1
        } else {
            hash
        }
    }

    /// The hashes this table holds, as a list, consuming it (#1588).
    ///
    /// Reuses the table's own allocation rather than collecting into a fresh
    /// `Vec`: `retain` compacts in place, so a saturated 8 MiB table becomes
    /// a 6 MiB list of 786,432 hashes with no second buffer alive at any
    /// point, and with capacity already in hand for the walk that extends it.
    /// The order is the table's slot order, which is hash-scattered and
    /// meaningless -- the caller sorts.
    fn into_hashes(mut self) -> Vec<u64> {
        self.slots.retain(|&hash| hash != 0);
        self.slots
    }

    /// Whether the next insertion would have to grow a table already at
    /// this type's private `MAX_SLOTS` ceiling -- #1588.
    ///
    /// Exactly [`insert`](Self::insert)'s own growth predicate, ANDed with
    /// "and it cannot grow", so this turns true at precisely the moment the
    /// old code would have allocated the next table. A caller that sees it
    /// must stop probing and settle its object some other way *before*
    /// calling `insert` again -- both because `insert` degrades to an
    /// unconditional conservative `true` past this point, and because that
    /// answer would send a wide object into `collapse_confirmed_repeat`,
    /// whose owned `String` per field is far more memory than the table this
    /// ceiling exists to bound.
    pub fn saturated(&self) -> bool {
        self.slots.len() >= Self::MAX_SLOTS && (self.len + 1) * 4 > self.slots.len() * 3
    }

    /// Whether nothing has been recorded yet.
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    /// The key count at which a growing table turns [`saturated`](Self::saturated)
    /// -- the most distinct keys one object may hold and still be settled
    /// by a table (#3333).
    ///
    /// A caller that collects an object's hashes first and settles them
    /// afterwards ([`has_repeat`](Self::has_repeat)) settles a list this
    /// long or longer some other way, so it builds a table no larger than
    /// `MAX_SLOTS`: the canonical echo scan sorts it ([`any_hash_repeats`],
    /// #7293), as `DistinctKeyCursors` does past its table's ceiling.
    pub const SATURATING_KEYS: usize = Self::MAX_SLOTS * 3 / 4;

    /// Whether `hashes` holds the same value twice, through a table sized
    /// for exactly that many keys (#3333).
    ///
    /// The batch form of [`insert`](Self::insert), for a caller that has
    /// every hash in hand before it needs the answer: with the count known
    /// there is nothing to grow, so each key is probed once and never
    /// rehashed. Conservative in the same way (two distinct keys sharing a
    /// 64-bit hash count as a repeat), and folds each hash the same way, so
    /// it agrees with a loop of `insert`s over the same list.
    ///
    /// A list of [`SATURATING_KEYS`](Self::SATURATING_KEYS) hashes or more
    /// answers `true` without building anything, as a saturated table's
    /// `insert` does: the table sized for it would be wider than
    /// `MAX_SLOTS`.
    #[inline]
    pub fn has_repeat(hashes: &[u64]) -> bool {
        // Past the ceiling the answer is the conservative one, as a
        // saturated table's `insert` gives it, rather than a table wider
        // than `MAX_SLOTS`.
        if hashes.len() >= Self::SATURATING_KEYS {
            return true;
        }
        let table = Self::with_capacity(hashes.len());
        let (mut slots, mask) = (table.slots, table.mask);
        for &hash in hashes {
            let hash = Self::fold_hash(hash);
            let mut at = (hash as usize) & mask;
            loop {
                match slots[at] {
                    0 => {
                        slots[at] = hash;
                        break;
                    }
                    seen if seen == hash => return true,
                    _ => at = (at + 1) & mask,
                }
            }
        }
        false
    }

    /// Double the table and re-place what it holds.
    ///
    /// Rehashing needs no keys: the slots *are* the hashes, which is the
    /// whole reason a caller that cannot count its keys up front (the
    /// streaming `keys_unsorted` writer) can still use this.
    fn grow(&mut self) {
        let slots = (self.slots.len() * 2).max(Self::MIN_SLOTS);
        let old = core::mem::replace(&mut self.slots, vec![0; slots]);
        self.mask = slots - 1;
        for hash in old {
            if hash == 0 {
                continue;
            }
            let mut at = (hash as usize) & self.mask;
            while self.slots[at] != 0 {
                at = (at + 1) & self.mask;
            }
            self.slots[at] = hash;
        }
    }
}

impl Default for KeyHashes {
    fn default() -> Self {
        Self::new()
    }
}

/// The sorted, deduplicated hashes that occur more than once in `sorted`,
/// plus how many distinct hash values it holds in total.
///
/// `sorted` must already be sorted ascending; the returned list is too, so
/// callers can `binary_search` it.
fn shared_hashes(sorted: &[u64]) -> (Vec<u64>, usize) {
    let mut shared = Vec::new();
    let mut distinct = 0usize;
    let mut i = 0usize;
    while i < sorted.len() {
        let mut j = i + 1;
        while j < sorted.len() && sorted[j] == sorted[i] {
            j += 1;
        }
        distinct += 1;
        if j - i > 1 {
            shared.push(sorted[i]);
        }
        i = j;
    }
    (shared, distinct)
}

/// Whether an already-sorted hash list holds the same value twice.
fn hashes_repeat(sorted: &[u64]) -> bool {
    sorted.windows(2).any(|pair| pair[0] == pair[1])
}

/// Number of distinct values in an already-sorted slice, and whether any
/// value occurs more than once.
fn distinct_sorted(sorted: &[String]) -> (usize, bool) {
    let mut distinct = 0usize;
    let mut repeated = false;
    let mut i = 0usize;
    while i < sorted.len() {
        let mut j = i + 1;
        while j < sorted.len() && sorted[j] == sorted[i] {
            j += 1;
        }
        distinct += 1;
        repeated |= j - i > 1;
        i = j;
    }
    (distinct, repeated)
}

/// What an object's keys look like under the collapse rule, measured
/// without materializing the field list.
///
/// The census walks the cons-list keeping **8 bytes per field** -- one
/// fingerprint -- where materializing keeps a four-cursor `DocumentField`
/// (152 bytes for JSON). On a 1M-field object that is the difference
/// between ~8 MB and ~200 MB, which matters because `length` and the
/// `LazyKeys` probe both only ever wanted the *answer*, never the fields.
struct KeyCensus {
    /// Distinct stringifiable keys.
    distinct: usize,
    /// Fields whose key does not stringify at all (a YAML alias or complex
    /// key). Each is its own field: with no name to collapse *on*, it can
    /// neither absorb another field nor be absorbed.
    unkeyed: usize,
    /// Whether any key occurred more than once.
    repeated: bool,
    /// Whether the object holds a member the format's grammar never allowed
    /// -- a non-string key, or a trailing child with no sibling to pair as
    /// its value (#1194).
    ///
    /// Rides the census rather than taking a walk of its own: `length` is
    /// the caller, and the census already visits every key. A separate
    /// pre-check measured **+64%** on `length` over a 20 MB `wide`
    /// document, which is what "only where the caller was going to walk
    /// anyway" has to actually mean.
    malformed: bool,
}

impl KeyCensus {
    /// The field count the object presents once repeated keys collapse.
    fn effective_len(&self) -> usize {
        self.distinct + self.unkeyed
    }
}

/// Fewest hashes the bitset prefilter ([`prefilter_candidates`]) runs on;
/// below this the plain sort is already cheap and the two bitsets are not
/// worth allocating. Measured for [`repeated_hashes`] on `map(length)` over
/// many equal objects: 8 keys per object is 1-2% slower with the prefilter,
/// 32 is a wash, 128 is 2% faster (#3343).
///
/// This and [`PREFILTER_MAX`] also gate [`any_hash_repeats`], behind
/// `to_entries`-style materializing walks and the printer (#4169). Those were
/// checked against these bounds, not tuned on their own: at 32 to 512 keys
/// per object they measured within the layout band either way, so retuning
/// on `length` alone moves them too.
const PREFILTER_MIN: usize = 128;

/// Most hashes the bitset prefilter runs on, for both of its callers. Above this
/// the bitsets (two of `8 * n` bits, rounded up to a power of two) outgrow the
/// cache the prefilter relies on and the sort streams better.
const PREFILTER_MAX: usize = 1 << 21;

/// The prefilter gives up when more than `1 / PREFILTER_MAX_ARRIVAL_SHARE` of
/// the hashes landed on an already-set bit: four to eight times what random
/// hashes do (3-6%, as rounding the bitset up to a power of two makes it 8 to
/// 16 bits per hash).
const PREFILTER_MAX_ARRIVAL_SHARE: usize = 4;

/// Bits of bitset per hash, before rounding up to a power of two. The
/// prefilter hands the sort only the hashes on a bit that was set twice,
/// roughly `1 / bits per hash` of them, so this trades cache footprint against
/// how much is left to sort. On a 7950X 16 measured 1.4% slower than 8 and 32
/// measured 4.2% slower (the two bitsets of a 159 K-key object are 0.5 MB at 8
/// and 1 MB at 16, against that core's 1 MB L2; the mechanism was not
/// isolated).
const PREFILTER_BITS_PER_HASH: usize = 8;

/// The hashes that occur more than once in `hashes`, sorted ascending and
/// deduplicated, plus how many distinct values `hashes` holds in total
/// (#3343) -- what `sort_unstable` followed by [`shared_hashes`] answers,
/// without sorting every hash when almost none repeat.
///
/// A real object almost never repeats a key, so the sort of all `n` hashes
/// (25 M instructions for the 159 K keys of perf-guard's `wide` fixture) is
/// spent proving that nothing matched. Instead one pass sets a bit per hash
/// in a bitset and, in a second bitset, remembers every bit that was already
/// set. A hash whose bit was never set twice cannot equal any other hash, so
/// only the hashes on a doubly-set bit -- roughly a tenth, almost all of them
/// accidental collisions of the *bitset*, not of the hashes -- go on to the
/// sort. The answer is exact: every occurrence of a repeated hash sits on a
/// doubly-set bit, and every other hash is distinct.
///
/// Measured against the sort on a 7950X and an M4 Pro: faster at every
/// width from 159 K to 1.9 M keys on both. The alternatives lost on at least
/// one of them (an exactly-sized table by 4-12% on the 7950X, an in-place
/// radix partition by 3-38% on both); see `docs/parsing/json.md`.
fn repeated_hashes(mut hashes: Vec<u64>) -> (Vec<u64>, usize) {
    let n = hashes.len();
    let Some(mut candidates) = prefilter_candidates(&hashes) else {
        hashes.sort_unstable();
        return shared_hashes(&hashes);
    };
    // Every hash left out sat alone on its bit, so each is its own value.
    let alone = n - candidates.len();
    candidates.sort_unstable();
    let (shared, distinct) = shared_hashes(&candidates);
    (shared, alone + distinct)
}

/// The values that occur more than once in `hashes`, sorted ascending and
/// deduplicated: [`repeated_hashes`]'s list, for the printer's collapse
/// (`jq_runner/object_fields.rs`), which decodes only the keys that carry one (#7311).
#[doc(hidden)]
pub fn shared_key_hashes(hashes: Vec<u64>) -> Vec<u64> {
    repeated_hashes(hashes).0
}

/// [`shared_key_hashes`]'s list by [`any_hash_repeats`]'s route (#7310): the
/// prefilter, a sort of what it leaves, and a test for a repeat, with the list
/// collected only when that test finds one. So a list with no repeat costs
/// exactly what `any_hash_repeats` charges it, and answers empty: for the
/// canonical scan, which settles every wide object's keys and needs the
/// shared hashes only for the rare one that repeats. Through
/// [`repeated_hashes`], which also counts the distinct hashes, the 7.1 M keys
/// of the 100 MB `wide` object without a repeat cost 85 M more instructions
/// (`-c .`, 1.7%, 7950X).
#[doc(hidden)]
pub fn shared_key_hashes_if_any(hashes: Vec<u64>) -> Vec<u64> {
    let mut sorted = prefilter_candidates(&hashes).unwrap_or(hashes);
    sorted.sort_unstable();
    if !hashes_repeat(&sorted) {
        return Vec::new();
    }
    shared_hashes(&sorted).0
}

/// Whether any value occurs more than once in `hashes` (#4169) -- what
/// `sort_unstable` followed by [`hashes_repeat`] answers, through the same
/// bitset prefilter as [`repeated_hashes`], for the batch callers that need
/// only the yes/no and not the shared list or the distinct count.
///
/// When no bit was set twice no hash can repeat, and nothing is sorted at
/// all; otherwise only the candidates on a doubly-set bit are.
#[doc(hidden)]
pub fn any_hash_repeats(mut hashes: Vec<u64>) -> bool {
    match prefilter_candidates(&hashes) {
        Some(mut candidates) => {
            candidates.sort_unstable();
            hashes_repeat(&candidates)
        }
        None => {
            hashes.sort_unstable();
            hashes_repeat(&hashes)
        }
    }
}

/// The bitset prefilter shared by [`repeated_hashes`] and
/// [`any_hash_repeats`]: the hashes that landed on a bit another hash had
/// also set, in their original order and unsorted, or `None` when the
/// caller should sort the whole list instead -- the count is below
/// [`PREFILTER_MIN`] or above [`PREFILTER_MAX`], or too many hashes collided on
/// the bitset for it to be filtering (see [`PREFILTER_MAX_ARRIVAL_SHARE`]).
///
/// Every occurrence of a repeated value is among the candidates, so the
/// candidates repeat exactly when `hashes` does, and each hash left out
/// occurs exactly once.
fn prefilter_candidates(hashes: &[u64]) -> Option<Vec<u64>> {
    let n = hashes.len();
    if !(PREFILTER_MIN..=PREFILTER_MAX).contains(&n) {
        return None;
    }
    // Hashes are well mixed (`key_hash_checked` ends in a splitmix64
    // finalizer), so the low bits index uniformly.
    let bits = (n * PREFILTER_BITS_PER_HASH).next_power_of_two().max(64);
    let mask = bits - 1;
    let mut seen = vec![0u64; bits / 64];
    let mut twice = vec![0u64; bits / 64];
    // Hashes that arrived on a bit another hash had already set.
    let mut arrivals = 0usize;
    for &hash in hashes {
        let at = hash as usize & mask;
        let bit = 1u64 << (at & 63);
        let already = seen[at >> 6] & bit;
        seen[at >> 6] |= bit;
        twice[at >> 6] |= already;
        arrivals += usize::from(already != 0);
    }
    // Random hashes give 3-6% of `n` arrivals. Far more means the filter is
    // not filtering -- a document that really repeats most of its keys, or
    // keys chosen so their hashes share low bits (the hash is unkeyed) -- so
    // sort everything rather than also copy it first. That bounds the worst
    // case at the two bitset allocations, one pass and the sort the prefilter
    // was meant to avoid.
    if arrivals > n / PREFILTER_MAX_ARRIVAL_SHARE {
        return None;
    }
    drop(seen);
    Some(
        hashes
            .iter()
            .copied()
            .filter(|&hash| {
                let at = hash as usize & mask;
                twice[at >> 6] & (1u64 << (at & 63)) != 0
            })
            .collect(),
    )
}

/// Take the census of `fields` (see [`KeyCensus`]).
///
/// One key-only walk collects a hash per field, [`repeated_hashes`] says
/// which of them occur more than once, and only if some do is the object
/// walked a second time to separate real repeats from 64-bit collisions. The
/// hashes go into a plain `Vec` rather than a [`KeyHashes`] probed as the walk
/// goes: a `KeyHashes` left to grow into a wide object rehashes everything it
/// holds at every doubling and measured *slower* than a sort
/// (`keys_unsorted` on `wide/10mb` went +110% to +146% against the
/// pre-#1385 baseline), and one sized exactly from the `Vec` afterwards is a
/// random-access table that lost to the sort by 4-10% on a 7950X even at
/// 159 K keys (#3343) while winning on an M4 Pro -- the architecture split
/// [`KeyHashes`] records for #1514.
fn census<F: DocumentFields>(fields: &F) -> KeyCensus {
    let HashWalk {
        shared,
        distinct_hashes,
        unkeyed,
        malformed,
    } = hash_walk(fields, false);
    if shared.is_empty() {
        return KeyCensus {
            distinct: distinct_hashes,
            unkeyed,
            repeated: false,
            malformed,
        };
    }

    // A shared hash is nearly always a genuine repeat, but two different
    // keys can collide, and counting those as one would be wrong. Re-walk
    // owning *only* the colliding keys -- on an ordinary duplicate that is
    // a handful of strings, not one per field. `uncons_key` (#1514), same
    // as the first walk: a census never looks at values.
    let mut colliding: Vec<String> = Vec::new();
    let mut walk = fields.clone();
    while let Some((key, _cursor, rest)) = walk.uncons_key() {
        // `key_hash_of` answers `Some` only for a key that stringifies,
        // so the `key_string` is how the owned spelling is obtained here,
        // not a second filter that could drop a counted field.
        if let Some(k) = key_hash_of(&key)
            .filter(|hash| shared.binary_search(hash).is_ok())
            .and_then(|_| key.key_string())
        {
            colliding.push(k.into_owned());
        }
        walk = rest;
    }
    colliding.sort_unstable();
    let (distinct_colliding, repeated) = distinct_sorted(&colliding);
    KeyCensus {
        // `distinct_hashes` counts distinct *hashes*; every colliding
        // group contributed exactly one of them, so swap each group's
        // single hash for however many distinct keys it actually held.
        distinct: distinct_hashes - shared.len() + distinct_colliding,
        unkeyed,
        repeated,
        malformed,
    }
}

/// What [`hash_walk`] learns from one key-only walk over an object.
struct HashWalk {
    /// The key hashes that occur more than once, sorted and deduplicated.
    /// Every field whose key repeats has one of these; so, rarely, does a
    /// field whose key only shares a 64-bit hash with a different one.
    shared: Vec<u64>,
    /// How many distinct hashes the stringifiable keys have.
    distinct_hashes: usize,
    /// See [`KeyCensus::unkeyed`].
    unkeyed: usize,
    /// See [`KeyCensus::malformed`].
    malformed: bool,
}

/// The first walk of [`census`]: a hash per key, the member checks, and
/// which hashes repeat. [`repeat_plan_checked`] takes it too, because the
/// shared hashes are what let it decode only the keys that can collapse.
fn hash_walk<F: DocumentFields>(fields: &F, collections_as_empty: bool) -> HashWalk {
    let mut hashes: Vec<u64> = Vec::new();
    let mut unkeyed = 0usize;
    let mut malformed = false;
    let mut walk = fields.clone();
    let mut is_first = true;
    let mut last_key_cursor: Option<F::Cursor> = None;
    while let Some((key, cursor, rest)) = walk.uncons_key() {
        // #1677: both checks are free here -- comma-before-key reuses
        // `key`'s own decode, and colon-before-value scans forward from
        // it (`key_only_value_delimiter_ok`) rather than resolving the
        // value's own position.
        let (hash, key_end) = key_hash_and_end_of(&key);
        if !key_delimiter_ok::<F>(&key, &cursor, is_first)
            || !colon_after_key_end_ok::<F>(key_end, &cursor)
        {
            malformed = true;
        }
        match hash {
            Some(hash) => hashes.push(hash),
            // `key_hash_of` answers `None` for exactly the keys that do not
            // stringify, so this is the only branch [`key_is_malformed`] can
            // fire on -- and it is never taken by a well-formed document.
            // A collection key (#7292) hashes as the empty text yq gives it, as
            // `collapse_key_hash_of` does, when the caller asks for that.
            None if collections_as_empty && key.key_collapses_as_empty() => {
                hashes.push(empty_text_hash());
            }
            None => {
                unkeyed += 1;
                malformed |= key_is_malformed(&key);
            }
        }
        last_key_cursor = Some(cursor);
        walk = rest;
        is_first = false;
    }
    // `walk` is the list this loop *finished* on, the only list
    // `ends_unpaired` answers for (#1194), and asking it is O(1).
    malformed |= walk.ends_unpaired();
    // #2307: trailing stray comma after a real last field (`{"a":1,}`) --
    // `census` never checked this at all, unlike every sibling walk in this
    // file. `walk` finished naturally, so `last_key_cursor` is genuinely
    // the object's last field; see `last_field_trailing_gap_ok`'s own doc
    // comment for the O(1) hop and the container-typed-last-child residual
    // gap (#2243) this inherits.
    malformed |= !last_field_trailing_gap_ok(last_key_cursor, b'}');
    let (shared, distinct_hashes) = repeated_hashes(hashes);
    HashWalk {
        shared,
        distinct_hashes,
        unkeyed,
        malformed,
    }
}

/// What jq's duplicate-key rule does to the fields of one object, by
/// position in its field walk, for a writer that streams the fields rather
/// than holding them (#7311).
///
/// Only the fields whose key can collapse have a step; every other field is
/// written as it stands. A repeated key's first occurrence keeps its position
/// and takes its last occurrence's value, and every later occurrence is
/// dropped: the rule `collapse_repeated` applies, without the list of every
/// field it needs. On a 100 MB object of 7.1 M keys with one repeat, that
/// list and its map of every key took the print's peak to 2.6-2.9 GB; this holds
/// two steps. A step is a position and a slot, and a value cursor is kept per
/// slot, so an object that repeats a few keys a million times holds 16 bytes
/// per occurrence and one cursor per key; the JSON printer's plan holds 24
/// more per occurrence, where its field lies in the text (#7346).
pub(crate) struct RepeatPlan<C> {
    /// One per field that has a step, in walk order.
    steps: Vec<RepeatStep>,
    /// The value each slot's field is written with: its key's last occurrence's.
    values: Vec<C>,
    /// The next step [`RepeatPlan::fate`] has not reached yet.
    next: usize,
    /// Where each step's field lies in the text, one per step, when the walk
    /// that built the plan read the text (the JSON printer's text walk,
    /// #7350), so that a writer can copy the text between steps rather than
    /// walk it (#7346). Empty otherwise.
    spans: Vec<StepSpan>,
}

/// Where one step's field of a [`RepeatPlan`] lies in the text (#7346): the
/// positions of its key, of its value, and of the key of the field after it,
/// or [`StepSpan::LAST`] when it is the object's last field. Three positions
/// a walk reads in constant time, so the field's end is never searched for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct StepSpan {
    pub(crate) key: usize,
    pub(crate) value: usize,
    pub(crate) next: usize,
}

impl StepSpan {
    /// [`StepSpan::next`] of the object's last field.
    pub(crate) const LAST: usize = usize::MAX;

    /// How many steps a plan records spans for before it gives them up when
    /// more than half the fields walked so far have a step; a plan that ends
    /// with more than half its fields stepped gives them up too
    /// ([`StepSpan::dense`]). Past that share the walk writes the object for
    /// less: each span costs 24 bytes, and the text print saves only the
    /// fields without a step. With spans, an object of 20 keys followed by
    /// one key a million times read 2,450 M instructions instead of 2,004 M
    /// and peaked at 74 MB instead of 42 MB (M4 Pro, `.`, #7346, when each
    /// span also cost three text-position lookups). The check during the walk
    /// sees only the fields walked so far, so it waits for this many steps
    /// (1.5 MB of spans) before it judges: an object whose repeats cluster in
    /// its first fields keeps its spans unless they number more than this.
    pub(crate) const DENSE_FROM: usize = 1 << 16;

    /// Whether a plan with `steps` steps over the `fields` fields walked so far
    /// gives up its spans ([`StepSpan::DENSE_FROM`]): during the walk, past
    /// the floor, and at its end (`end`, `fields` the object's whole count),
    /// at any size.
    pub(crate) fn dense(steps: usize, fields: usize, end: bool) -> bool {
        steps * 2 > fields && (end || steps > Self::DENSE_FROM)
    }
}

/// One field of a [`RepeatPlan`]: its position, and the slot of the value
/// written there, or [`RepeatStep::DROPPED`].
struct RepeatStep {
    at: usize,
    slot: usize,
}

impl RepeatStep {
    /// The slot of a field that is not written.
    const DROPPED: usize = usize::MAX;
}

/// What a [`RepeatPlan`] makes of one field.
pub(crate) enum FieldFate<C> {
    /// Written as it stands.
    Unchanged,
    /// Written with this value, its key's last occurrence's.
    Value(C),
    /// A later occurrence of a key already written: not written.
    Dropped,
}

impl<C: Copy> RepeatPlan<C> {
    /// What becomes of the field at position `at` of the walk. Asked once
    /// per field, in walk order.
    pub(crate) fn fate(&mut self, at: usize) -> FieldFate<C> {
        match self.steps.get(self.next) {
            Some(step) if step.at == at => {
                self.next += 1;
                match self.values.get(step.slot) {
                    Some(&value) => FieldFate::Value(value),
                    None => FieldFate::Dropped,
                }
            }
            _ => FieldFate::Unchanged,
        }
    }

    /// The value cursors of the fields the rule keeps, in their order: the
    /// values a collapsed field list holds, without the list (`map` over an
    /// object that repeats a key). The walk is `uncons`, as the list's was.
    pub(crate) fn value_cursors<F: DocumentFields<Cursor = C>>(mut self, fields: &F) -> Vec<C> {
        let mut out = Vec::new();
        let mut walk = fields.clone();
        let mut at = 0usize;
        while let Some((_, value_cursor, rest)) = walk.uncons_cursors() {
            match self.fate(at) {
                FieldFate::Unchanged => out.push(value_cursor),
                FieldFate::Value(cursor) => out.push(cursor),
                FieldFate::Dropped => {}
            }
            at += 1;
            walk = rest;
        }
        out
    }

    /// Every step in walk order, as where its own field lies in the text and
    /// the value it is written with, `None` for a field that is dropped
    /// (#7346). `None` when the plan has no spans.
    pub(crate) fn spanned_steps(&self) -> Option<impl Iterator<Item = (StepSpan, Option<C>)> + '_> {
        (!self.spans.is_empty()).then(|| {
            self.steps
                .iter()
                .zip(&self.spans)
                .map(|(step, &span)| (span, self.values.get(step.slot).copied()))
        })
    }

    /// The spans of every step, in walk order ([`RepeatPlan::spanned_steps`]),
    /// for a writer that looks up where a planned value's own field ends.
    pub(crate) fn spans(&self) -> &[StepSpan] {
        &self.spans
    }
}

/// The [`RepeatPlan`] for `fields` under the mode's duplicate-key rule, refusing an object whose
/// members the format's grammar never allowed (#1194, #1677, #2261) -- the streaming writer's
/// gate (#2720, #7311).
///
/// `Ok(None)` is the answer a writer wants for the overwhelmingly common object: well-formed,
/// no repeated key (or `collapse` off), so the fields can be streamed straight off `uncons` in
/// document order. `Err` is the same `malformed_member_error` the materializing
/// [`effective_fields_checked`] raises; the checks are `census`'s, so a caller switching
/// between the two sees the same diagnostic. So is the one more `Err` both raise once a key
/// repeats: a malformed value a later occurrence shadows ([`shadowed_value_ok`], #7427).
///
/// It takes the census's key-only walk, then walks again decoding only the
/// keys whose hash is shared: a handful on an ordinary object, so the
/// second walk allocates next to nothing. A different key that merely
/// shares a hash gets its own slot, which keeps its field as it stands, and
/// an object where that is all that happened answers `Ok(None)`.
///
/// Whether a key repeats is the hashes' answer, as it is for `census`, but
/// which fields collapse is `collapse_repeated`'s: every key that stringifies,
/// compared by its string. The two agree unless some key has no hash -- a
/// YAML complex key (`? [x]`), or an escape that will not decode -- and then
/// every key is decoded, so `{a: 1, a: 2, [x]: 3, [x]: 4}` still collapses
/// both pairs under `map(f)`, as it did before and as yq does (#7311 review).
pub(crate) fn repeat_plan_checked<F: DocumentFields>(
    fields: &F,
    collapse: bool,
    collections_as_empty: bool,
) -> Result<Option<RepeatPlan<F::Cursor>>, EvalError> {
    let walked = hash_walk(fields, collections_as_empty);
    if walked.malformed {
        return Err(fields.malformed_member_error());
    }
    if !collapse || walked.shared.is_empty() {
        return Ok(None);
    }
    // Every value the plan drops is read on its way out (#7427): the writers
    // that take a plan write every value it keeps.
    plan_repeats(
        fields,
        &walked.shared,
        walked.unkeyed > 0,
        collections_as_empty,
        |key| collapse_key_hash_of(key, collections_as_empty),
        None,
        shadowed_value_ok,
    )
}

/// Where a cursor's node starts in its document's text:
/// [`repeat_plan_from_shared`]'s `position_of` (#7346).
pub(crate) type PositionOf<C> = fn(&C) -> Option<usize>;

/// [`repeat_plan_checked`]'s second walk alone, for a caller that knows the
/// object is well formed, that every key of it decodes, and which key hashes
/// it shares (#7310): the JSON printer, given all three by the canonical scan,
/// which hashed every key on its way to a wide object's closing `}`, for an
/// object its text walk leaves to the fields' walk (#7350).
///
/// `shared` is sorted and deduplicated, and `hash_of` is the hash it was
/// built under: the walk compares each key's `hash_of` against it, so a key
/// hashed one way and listed another would be missed. Keys are still grouped
/// by their decoded spelling, so a hash two different keys share is told
/// apart here, and an object where that is all that happened answers `None`.
///
/// `position_of`, when given, is asked where each step's key and value start
/// in the text, and where the key of the field after it does, so that the
/// writer can copy the fields between steps from the text (#7346,
/// [`RepeatPlan::spanned_steps`]). A position it cannot give, or a plan too
/// dense to keep them ([`StepSpan::dense`]), leaves the plan without spans.
pub(crate) fn repeat_plan_from_shared<F: DocumentFields>(
    fields: &F,
    shared: &[u64],
    hash_of: impl Fn(&F::Value) -> Option<u64>,
    position_of: Option<PositionOf<F::Cursor>>,
) -> Option<RepeatPlan<F::Cursor>> {
    // A certified object's values are well formed already, the ones a later
    // occurrence shadows included, so there is nothing to read them for.
    match plan_repeats(fields, shared, false, false, hash_of, position_of, |_| {
        Ok::<(), core::convert::Infallible>(())
    }) {
        Ok(plan) => plan,
        Err(never) => match never {},
    }
}

/// [`repeat_plan_checked`]'s second walk, for an object whose hashes repeat.
///
/// `shadowed` is handed each value a later occurrence of its key replaces,
/// before the plan drops it (#7427).
///
/// Out of line and cold, so that the gate the writers call for every object
/// stays as small as `collapsed_fields_checked`'s was. A build that kept this
/// walk, the JSON writer's plan loop and the printer's collapse in line read
/// up to 4% slower on a 7950X over objects that repeat nothing (`.` over a
/// 100 MB object the scan declines), at an instruction count within 0.05%;
/// with the three out of line it timed flat (#7311).
#[cold]
#[inline(never)]
fn plan_repeats<F: DocumentFields, E>(
    fields: &F,
    shared: &[u64],
    every_key: bool,
    collections_as_empty: bool,
    hash_of: impl Fn(&F::Value) -> Option<u64>,
    mut position_of: Option<PositionOf<F::Cursor>>,
    mut shadowed: impl FnMut(&F::Cursor) -> Result<(), E>,
) -> Result<Option<RepeatPlan<F::Cursor>>, E> {
    let mut plan = RepeatPlanBuilder::default();
    let mut spans: Vec<StepSpan> = Vec::new();
    // Whether the last step still waits for the position of the key after
    // its field.
    let mut awaiting_next = false;
    let mut walk = fields.clone();
    let mut at = 0usize;
    while let Some((key_cursor, value_cursor, rest)) = walk.uncons_cursors() {
        let key = key_cursor.value();
        // This key's position, when the step before it asked for it; a step
        // here reuses it.
        let mut key_at = None;
        if core::mem::take(&mut awaiting_next) {
            key_at = position_of.and_then(|of| of(&key_cursor));
            match (key_at, spans.last_mut()) {
                (Some(at), Some(last)) => last.next = at,
                _ => position_of = None, // patchcov: coverage tolerate-line reason="unreachable for JSON, the one caller: every cursor of a text-backed index has a position; kept so a format without one keeps no spans (#7346)"
            }
        }
        if let Some(name) = collapsing_key(&key, shared, every_key, collections_as_empty, &hash_of)
        {
            if let Some(of) = position_of {
                match (key_at.or_else(|| of(&key_cursor)), of(&value_cursor)) {
                    (Some(key), Some(value)) => spans.push(StepSpan {
                        key,
                        value,
                        next: StepSpan::LAST,
                    }),
                    _ => position_of = None, // patchcov: coverage tolerate-line reason="unreachable for JSON, the one caller: every cursor of a text-backed index has a position; kept so a format without one keeps no spans (#7346)"
                }
                awaiting_next = position_of.is_some();
                // Too many steps to be worth their spans: stop asking.
                if StepSpan::dense(spans.len(), at + 1, false) {
                    position_of = None;
                    awaiting_next = false;
                    drop(core::mem::take(&mut spans));
                }
            }
            if let Some(replaced) = plan.field(at, name, value_cursor) {
                shadowed(&replaced)?;
            }
        }
        at += 1;
        walk = rest;
    }
    if position_of.is_none() || StepSpan::dense(spans.len(), at, true) {
        drop(core::mem::take(&mut spans));
    }
    Ok(plan.finish(spans))
}

/// A [`RepeatPlan`] being built by a walk that meets an object's fields in
/// order and hands over only those whose key can collapse: the one definition
/// of the duplicate-key rule a plan carries, for [`plan_repeats`]'s walk of
/// the fields and for the JSON printer's walk of a certified object's text
/// (`text_repeat_plan`, `src/json/light.rs`, #7350), which must not drift
/// apart (#106).
pub(crate) struct RepeatPlanBuilder<C> {
    steps: Vec<RepeatStep>,
    values: Vec<C>,
    slots: SharedKeySlots,
    dropped: bool,
}

impl<C> Default for RepeatPlanBuilder<C> {
    fn default() -> Self {
        Self {
            steps: Vec::new(),
            values: Vec::new(),
            slots: SharedKeySlots::default(),
            dropped: false,
        }
    }
}

impl<C> RepeatPlanBuilder<C> {
    /// The field at position `at` of the walk, whose key collapses under
    /// `name` and whose value is `value`. The first field under a name keeps
    /// its place and is written with the last one's value; every later one is
    /// dropped. Answers the value this one replaces, which the plan no longer
    /// holds, when the name has occurred before (#7427).
    pub(crate) fn field(&mut self, at: usize, name: Cow<'_, str>, value: C) -> Option<C> {
        let hash = key_hash(name.as_bytes());
        self.field_hashed(at, hash, name, value)
    }

    /// [`RepeatPlanBuilder::field`] for a walk that has hashed `name` already:
    /// `hash` is its [`key_hash`] (the JSON text walk's, which hashes the raw
    /// spelling it hands over as `name`, #7350).
    pub(crate) fn field_hashed(
        &mut self,
        at: usize,
        hash: u64,
        name: Cow<'_, str>,
        value: C,
    ) -> Option<C> {
        debug_assert_eq!(hash, key_hash(name.as_bytes()));
        match self.slots.slot(hash, name, self.values.len()) {
            Some(slot) => {
                let replaced = core::mem::replace(&mut self.values[slot], value);
                self.steps.push(RepeatStep {
                    at,
                    slot: RepeatStep::DROPPED,
                });
                self.dropped = true;
                Some(replaced)
            }
            None => {
                self.steps.push(RepeatStep {
                    at,
                    slot: self.values.len(),
                });
                self.values.push(value);
                None
            }
        }
    }

    /// The plan, with `spans` (one per step, or none), or `None` when no field
    /// was dropped: every name the walk handed over occurred once, so the
    /// fields are written as they stand.
    pub(crate) fn finish(self, spans: Vec<StepSpan>) -> Option<RepeatPlan<C>> {
        debug_assert!(spans.is_empty() || spans.len() == self.steps.len());
        self.dropped.then_some(RepeatPlan {
            steps: self.steps,
            values: self.values,
            next: 0,
            spans,
        })
    }
}

/// The name `key` collapses under, when the collapse walks have to compare it:
/// its `hash_of` is in `shared` (sorted: the hashes that occur more than once,
/// or a superset, under that same hash), or `every_key` is set because some key
/// of the object has no hash to tell it apart by. `None` for every other key, which occurs once, and for
/// a key that does not stringify, which has no name to collapse on and keeps
/// its place.
fn collapsing_key<'v, V: DocumentValue>(
    key: &'v V,
    shared: &[u64],
    every_key: bool,
    collections_as_empty: bool,
    hash_of: impl Fn(&V) -> Option<u64>,
) -> Option<Cow<'v, str>> {
    if !every_key {
        let hash = hash_of(key)?;
        shared.binary_search(&hash).ok()?;
    }
    collapse_key_str(key, collections_as_empty)
}

/// The slot of each repeated key seen so far, for the collapse walks that
/// decode only the keys that can collapse ([`repeat_plan_checked`],
/// [`collapse_repeated_cursors`]).
///
/// Found by the key's [`key_hash`] and confirmed against the first key that
/// hash met, so an owned key is made once per distinct key and a key is not
/// run through a general-purpose hasher; a different key on the same hash goes
/// to an exact map of its own.
#[derive(Default)]
struct SharedKeySlots {
    by_hash: IndexMap<u64, (String, usize), core::hash::BuildHasherDefault<KeyHashIdentity>>,
    collided: IndexMap<String, usize>,
}

impl SharedKeySlots {
    /// The slot already claimed by `key`, whose [`key_hash`] is `hash`, or
    /// `None` after claiming `slot` for it.
    fn slot(&mut self, hash: u64, key: Cow<'_, str>, slot: usize) -> Option<usize> {
        match self.by_hash.get(&hash) {
            Some((first, at)) if first.as_str() == key.as_ref() => Some(*at),
            Some(_) => match self.collided.get(key.as_ref()) {
                Some(&at) => Some(at),
                None => {
                    self.collided.insert(key.into_owned(), slot);
                    None
                }
            },
            None => {
                self.by_hash.insert(hash, (key.into_owned(), slot));
                None
            }
        }
    }
}

/// Whether any key *may* occur more than once among already-walked fields.
///
/// The slice counterpart of [`census`], for callers that have had to
/// materialize the fields anyway: one hash per key, answered by
/// [`any_hash_repeats`] (#4169), which within the prefilter's gate (128 to
/// 2^21 hashes) sorts only the hashes its bitset could not clear, and sorts
/// them all otherwise.
///
/// Deliberately conservative, as [`KeyHashes::insert`] is: two distinct
/// keys sharing a 64-bit hash answer `true` here. The only caller,
/// [`effective_fields`], responds by running [`collapse_repeated`], which
/// decides on the keys themselves and returns the same field list when
/// nothing actually repeated -- so a collision costs one rebuild, never a
/// wrong answer.
///
/// A field whose key does not stringify (`key_str` answers `None`) never
/// compares equal to anything, including another such field.
fn keys_repeat<V: DocumentValue, C: DocumentCursor>(fields: &[DocumentField<V, C>]) -> bool {
    keys_repeat_with(fields, false)
}

/// [`keys_repeat`], hashing a collection key as `""` when `collections_as_empty` is set (#7354).
fn keys_repeat_with<V: DocumentValue, C: DocumentCursor>(
    fields: &[DocumentField<V, C>],
    collections_as_empty: bool,
) -> bool {
    if fields.len() < 2 {
        return false;
    }
    any_hash_repeats(
        fields
            .iter()
            .filter_map(|field| collapse_key_hash_of(&field.key, collections_as_empty))
            .collect(),
    )
}

/// [`keys_repeat`] for a caller holding a live [`DocumentFields`] walk
/// rather than a materialized slice -- "does any key repeat *anywhere* in
/// this object?", in the batch shape (#1588).
///
/// The escape hatch for an object too wide for [`DistinctKeyCursors`]'s
/// streaming [`KeyHashes`] probe. It costs one key-only walk and 8 bytes
/// per key, against the table's 24-38 (measured; see
/// [`KeyHashes::MAX_SLOTS`] for the table), and it hands back an answer
/// covering the *whole* object -- including the fields the streaming walk
/// has not reached yet -- so the caller can retire its probe outright
/// instead of carrying it to the end.
///
/// Deliberately conservative in exactly the way [`keys_repeat`] and
/// [`KeyHashes::insert`] are: two distinct keys sharing a 64-bit hash
/// answer `true`, and the caller resolves that against the keys themselves.
/// A field whose key does not stringify is skipped, matching the streaming
/// probe (which only inserts where `key_hash_of` answers `Some`), so the
/// two agree field for field.
///
/// Deliberately **not** [`census`], which is the other whole-object walk
/// here: that narrows a hash collision exactly, with one owned `String` per
/// colliding key, and re-runs the `,`/`:` delimiter checks (#1677) the
/// streaming walk has already run on every field it examined. This caller
/// needs neither.
///
/// It sorts every hash rather than asking [`any_hash_repeats`], which its
/// siblings [`keys_repeat`] and `spans_repeat` (`jq_runner/object_fields.rs`) do (#4169).
/// Measured on `keys_unsorted` over `wide` objects of 1.0 M to 2.0 M keys
/// (this function only runs past the 786,432-key saturation point), the
/// prefilter cut instructions by 6.5% but read -2.5% to +4.1% wall-clock on
/// an M4 Pro, slower at 1.55 M to 1.77 M keys and faster on either side;
/// the 7950X read +0.9% to -2.1%. The mechanism of the M4 Pro band was not
/// isolated, and the best case is about 2%, so the sort stays here.
///
/// `Vec::new()` and push, never `with_capacity` off a bound: #1588 measured
/// a hint 16x too large at **149.2 MiB** against 37.1 for no hint at all, on
/// a table whose exact size was 29.1 -- `alloc_zeroed`'s pages do fault in,
/// so a loose bound is the catastrophic failure here, not the conservative
/// one. Push growth reallocs instead, which extends in place, which is why
/// this shape measures a flat 8.3 bytes per key at 7.1M keys where the
/// table measures 37.8.
fn object_keys_repeat<F: DocumentFields>(seed: Vec<u64>, pending: &F::Value, rest: &F) -> bool {
    /// The one place a walked key's hash joins the list, so no call site can
    /// forget the fold `seed`'s own entries already carry -- see
    /// [`KeyHashes::fold_hash`] for why mixing folded and unfolded values
    /// would be wrong output rather than a slow path. A key that does not
    /// stringify contributes nothing, matching the streaming probe.
    fn push<V: DocumentValue>(key: &V, hashes: &mut Vec<u64>) {
        if let Some(hash) = key_hash_of(key) {
            hashes.push(KeyHashes::fold_hash(hash));
        }
    }

    let mut hashes = seed;
    // The key the caller had already taken off `rest` but not probed: it sits
    // between the seed and the walk and belongs to neither.
    push(pending, &mut hashes);
    let mut walk = rest.clone();
    while let Some((key, _cursor, rest)) = walk.uncons_key() {
        push(&key, &mut hashes);
        walk = rest;
    }
    hashes.sort_unstable();
    hashes_repeat(&hashes)
}

/// Apply the evaluation mode's duplicate-key rule to an object's fields.
///
/// When `collapse` is false (yq, `--preserve-input`'s *output*) every
/// occurrence is kept, in document order. When true (jq) a repeated key
/// collapses to its *first* position holding its *last* value -- see
/// `EvalSemantics::COLLAPSE_DUPLICATE_KEYS` for the reference behaviour,
/// and #1385 for why the rule sits on the mode axis rather than on this
/// per-format trait, where it lived until ADR-0018 rule 2.
///
/// The rebuild runs only when a key actually repeats. That matters: the
/// unconditional `IndexMap<String, _>` this replaced cost ~896 ns/field
/// against a ~54 ns/field bare walk, because it allocated a `String` per
/// key and stored a four-cursor `DocumentField` per entry whether or not
/// the object had any duplicate at all.
///
/// `Err` only when a key repeats and a value it shadows is malformed
/// (`shadowed_value_ok`, #7427): the caller reads the values, so it reads
/// the one jq parsed before keeping the last.
#[allow(clippy::type_complexity)] // STYLE-0004: effective_fields_checked's own Result<Vec<DocumentField<..>>, EvalError>; a named alias would add indirection for one wrapper.
pub fn effective_fields<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<Vec<DocumentField<F::Value, F::Cursor>>, EvalError> {
    effective_fields_with_raw_last(fields, collapse).map(|(fields, _)| fields)
}

/// [`effective_fields`], additionally handing back the raw last field's cursor (#2261).
///
/// The extra value is the *raw, pre-collapse* walk's own textually last
/// field's value cursor -- for a caller that (like `Builtin::ToEntries`'s
/// object arm) wants to check a trailing stray comma (`{"a":1,}`) against
/// the object's real last field.
///
/// **Not** `effective_fields(...).last()`: collapsing is "first position,
/// last value" (see `collapse_repeated`'s own doc comment) -- the
/// returned `Vec`'s own *order* still reflects first-occurrence position,
/// so its last element is whichever key's first occurrence happens to
/// sort last among survivors, not whichever field sits last in the source
/// text. `{"a":1,"b":2,"a":3}` collapses to `[("a", value 3), ("b", value
/// 2)]` in that order -- "b" last, even though "a"'s second occurrence is
/// the real last field before `}`. Checking the collapsed list's own last
/// entry there would scan the gap after `2`, see the perfectly ordinary
/// `,"a":3}` that follows it, and wrongly refuse a well-formed document
/// (the same mistake `DistinctKeyCursors::last_key_cursor`'s own doc
/// comment already describes and fixes for `keys`/`keys_unsorted`).
///
/// Free: `all_fields()`'s own `Vec` already exists in raw document order
/// before any collapsing runs, so reading its last element costs nothing
/// beyond the call this function already makes.
///
/// `Err` as [`effective_fields`]'s: a shadowed value that is malformed (#7427).
#[allow(clippy::type_complexity)] // STYLE-0004: mirrors effective_fields_checked's own Vec<DocumentField<..>>, plus the raw-last cursor; a named alias would add indirection for one extra wrapper.
pub fn effective_fields_with_raw_last<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<(Vec<DocumentField<F::Value, F::Cursor>>, Option<F::Cursor>), EvalError> {
    let all = fields.all_fields();
    let raw_last = all.last().map(|f| f.value_cursor);
    if !collapse {
        return Ok((all, raw_last));
    }
    if keys_repeat(&all) {
        Ok((collapse_repeated(all)?, raw_last))
    } else {
        Ok((all, raw_last))
    }
}

/// [`effective_fields`], refusing an object whose members the format's
/// grammar never allowed (#1194).
///
/// The value-cursor-carrying counterpart of [`effective_len_checked`], for a
/// caller that needs the fields themselves (`.[]`'s bare object arm) rather
/// than just a count. The check and the field list come out of the same
/// walk this function was already making, for the reason
/// `effective_len_checked`'s own doc comment gives: a caller-side pre-check
/// (`malformed_object_member`) would double the cost of a walk this function
/// already runs. `to_entries` is the one caller for which that redundant
/// walk is negligible (it materializes every value regardless), which is
/// why it keeps using the pre-check instead.
#[allow(clippy::type_complexity)] // STYLE-0004: mirrors effective_fields's own Vec<DocumentField<..>>, plus a Result for the #1194 check; a named alias would add indirection for one extra wrapper.
pub fn effective_fields_checked<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<Vec<DocumentField<F::Value, F::Cursor>>, EvalError> {
    effective_fields_checked_collapsing(fields, collapse, false)
}

/// [`effective_fields_checked`], collapsing every collection key (sequence or mapping key) into
/// the same `""` slot as a plain `""` key when `collections_as_empty` is set (#7354).
///
/// The path-yielding `.[]` and `..` counterpart of [`effective_value_cursors_checked`]'s
/// `collections_as_empty` parameter (#7292): `EvalSemantics::ITERATION_COLLAPSES_COLLECTION_KEYS`
/// sets it in yq mode and leaves it `false` in jq mode.
#[allow(clippy::type_complexity)] // STYLE-0004: mirrors effective_fields_checked's own Vec<DocumentField<..>>, plus a Result for the #1194 check; a named alias would add indirection for one extra wrapper.
pub(crate) fn effective_fields_checked_collapsing<F: DocumentFields>(
    fields: &F,
    collapse: bool,
    collections_as_empty: bool,
) -> Result<Vec<DocumentField<F::Value, F::Cursor>>, EvalError> {
    let mut out = Vec::new();
    let mut walk = fields.clone();
    let mut is_first = true;
    // #2261: the raw walk's own textually-last field, retained regardless of
    // any later collapse -- collapsing a repeated key onto its first
    // occurrence changes which *entries* `out` keeps, never where the
    // object's own closing `}` sits in the source text, so the trailing-gap
    // check below must run against the walk's real last field, not
    // whatever `out` holds once collapsing (if any) has run.
    let mut last_value_cursor: Option<F::Cursor> = None;
    while let Some((field, rest)) = walk.uncons() {
        if key_is_malformed(&field.key) {
            return Err(walk.malformed_member_error());
        }
        // #1677: free here too -- `uncons` already resolved both key and
        // value, so both checks reuse an existing decode.
        if !field.delimiters_ok::<F>(is_first) {
            return Err(walk.malformed_member_error());
        }
        last_value_cursor = Some(field.value_cursor);
        out.push(field);
        walk = rest;
        is_first = false;
    }
    if walk.ends_unpaired() {
        return Err(walk.malformed_member_error());
    }
    // #2261: trailing stray comma after a real last field (`{"a":1,}`) --
    // free here too, same reasoning as the #1677 checks above: this walk
    // already resolved every field's value cursor, `last_value_cursor`
    // included. No container cursor is available here to also check the
    // zero-field stray-comma shape (`{,}`, #2211) -- same documented
    // limitation as `to_owned_at_depth`'s own value-only callers.
    if let Some(last) = last_value_cursor {
        if !trailing_element_gap_ok(&last, b'}') {
            return Err(walk.malformed_member_error());
        }
    }
    if collapse && keys_repeat_with(&out, collections_as_empty) {
        out = collapse_repeated_with(out, collections_as_empty, shadowed_value_ok)?;
    }
    Ok(out)
}

/// [`effective_fields_checked`]'s fields, one at a time, without its list where nothing in the
/// object needs one (#7260).
///
/// That list holds a whole [`DocumentField`] per field (key and value decoded, both cursors: 144
/// bytes on a JSON document) for as long as the caller walks it, which on the 82,210-field
/// `wide-1mb` object was an 18 MiB block live at `map_values`' and `to_entries`' peaks, half of
/// `map_values`'. For an object `stream_len` accepts, the iterator walks `uncons` itself, in
/// the order the list held. Any other object (one the census, `hash_walk`, calls malformed, or
/// one with a key hash that repeats under `collapse`) gets the list, and the same `Err` the list
/// raises, so the rule for a repeated key and every diagnostic are the list's own.
pub fn effective_fields_checked_iter<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<EffectiveFields<F>, EvalError> {
    match stream_len(fields, collapse) {
        Some(len) => Ok(EffectiveFields::walk(fields, len)),
        None => effective_fields_checked(fields, collapse).map(EffectiveFields::listed),
    }
}

/// How many fields `fields` has, when they can be walked as they stand in place of
/// [`effective_fields_checked`]'s list: `None` for an object the census calls malformed (whose
/// caller then raises, or not, exactly as the list's walk does), or whose key hashes repeat under
/// `collapse` (whose collapse is the list's).
///
/// The census's key-only walk, with its checks ([`repeat_plan_checked`] leans on the same
/// agreement with the list's), and one 8-byte hash per key, where the list held 144 bytes per
/// field.
pub(crate) fn stream_len<F: DocumentFields>(fields: &F, collapse: bool) -> Option<usize> {
    let walked = hash_walk(fields, false);
    if walked.malformed || (collapse && !walked.shared.is_empty()) {
        return None;
    }
    // With no hash shared, each hashed key is its own distinct hash; every other key is unkeyed.
    // Without `collapse` a shared hash still counts once in `distinct_hashes`, so count again.
    if walked.shared.is_empty() {
        Some(walked.distinct_hashes + walked.unkeyed)
    } else {
        Some(fields.len())
    }
}

/// How many fields `fields`' raw walk holds, counted by the key-only walk: no value is resolved, no
/// key is hashed and nothing is checked (#7406).
///
/// For a caller that walks every field under no collapse (yq mode's `to_entries`), which needs the
/// count only to size its result and runs the list's own checks as it walks, so that
/// [`stream_len`]'s census would decide nothing for it.
pub(crate) fn raw_walk_len<F: DocumentFields>(fields: &F) -> usize {
    let mut count = 0usize;
    let mut walk = fields.clone();
    while let Some((_, _, rest)) = walk.uncons_key() {
        count += 1;
        walk = rest;
    }
    count
}

/// The fields of [`effective_fields_checked_iter`]: a walk of the object, or the list.
pub struct EffectiveFields<F: DocumentFields> {
    inner: EffectiveFieldsInner<F>,
    remaining: usize,
}

enum EffectiveFieldsInner<F: DocumentFields> {
    Walk(F),
    Listed(alloc::vec::IntoIter<DocumentField<F::Value, F::Cursor>>),
}

impl<F: DocumentFields> EffectiveFields<F> {
    /// The fields of `fields` as they stand, `len` of them.
    pub(crate) fn walk(fields: &F, len: usize) -> Self {
        Self {
            inner: EffectiveFieldsInner::Walk(fields.clone()),
            remaining: len,
        }
    }

    /// The fields of a list.
    pub(crate) fn listed(list: Vec<DocumentField<F::Value, F::Cursor>>) -> Self {
        Self {
            remaining: list.len(),
            inner: EffectiveFieldsInner::Listed(list.into_iter()),
        }
    }
}

impl<F: DocumentFields> Iterator for EffectiveFields<F> {
    type Item = DocumentField<F::Value, F::Cursor>;

    fn next(&mut self) -> Option<Self::Item> {
        let field = match &mut self.inner {
            EffectiveFieldsInner::Walk(walk) => {
                let (field, rest) = walk.uncons()?;
                *walk = rest;
                field
            }
            EffectiveFieldsInner::Listed(list) => list.next()?,
        };
        self.remaining = self.remaining.saturating_sub(1);
        Some(field)
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        (self.remaining, Some(self.remaining))
    }
}

impl<F: DocumentFields> ExactSizeIterator for EffectiveFields<F> {}

/// The value cursors of [`effective_fields_checked`]'s list, in its order, without that list
/// (#7290): what `.[]` over an object hands on.
///
/// The same walk and the same checks, in the same order, so it raises exactly what
/// `effective_fields_checked` raises. It keeps one value cursor and one key hash per field where
/// that function keeps a whole [`DocumentField`] (key and value decoded, both cursors: 144 bytes
/// on a JSON document), and `.[]` used to keep that list's allocation as its cursor list, since
/// collecting `into_iter().map(..)` reuses the source buffer. On `wide-100mb` (8.2 M fields) that
/// buffer was 1.2 GB of the run's peak.
///
/// The keys are hashed [`KEY_HASH_BATCH`] at a time rather than one per step of the walk, which
/// measured 3-5% faster on an M4 Pro over an object whose values are containers, where hashing
/// inside the walk was 2-4% slower than the field list it replaced. The first
/// [`SMALL_OBJECT_FIELDS`] hashes live on the stack and are compared pairwise, so an object that
/// small allocates nothing but its cursor list: the batch and the hash list, and the sort, are
/// for a wider one. A one-field object hashes nothing, as `keys_repeat` did not.
///
/// Only an object whose key hashes repeat, under a collapsing mode, walks a second time
/// (`collapse_repeated_cursors`): the collapse needs the keys, and a hash shared by two
/// different keys collapses nothing there.
#[allow(clippy::iter_with_drain)] // the batch's buffer is reused for every batch of the walk, which `into_iter()` would give up
pub fn effective_value_cursors_checked<F: DocumentFields>(
    fields: &F,
    collapse: bool,
    collections_as_empty: bool,
) -> Result<Vec<F::Cursor>, EvalError> {
    let mut out = Vec::new();
    // The hashes of the first `SMALL_OBJECT_FIELDS` keyed fields; past them, `hashes` takes
    // these and every later one, through `batch`.
    let mut small = [0u64; SMALL_OBJECT_FIELDS];
    let mut small_len = 0usize;
    let mut first_key: Option<F::Value> = None;
    let mut hashes: Vec<u64> = Vec::new();
    let mut batch: Vec<F::Value> = Vec::new();
    let mut walk = fields.clone();
    let mut is_first = true;
    while let Some((key_cursor, value_cursor, rest)) = walk.uncons_cursors() {
        let key = key_cursor.value();
        if key_is_malformed(&key) {
            return Err(walk.malformed_member_error());
        }
        if !member_delimiters_ok::<F>(&key, &key_cursor, None, &value_cursor, is_first) {
            return Err(walk.malformed_member_error());
        }
        out.push(value_cursor);
        if collapse {
            if out.len() == 1 {
                // A lone field repeats nothing, so its key is hashed only once a second arrives.
                first_key = Some(key);
            } else if out.len() <= SMALL_OBJECT_FIELDS {
                for key in first_key.take().iter().chain(core::iter::once(&key)) {
                    if let Some(hash) = collapse_key_hash_of(key, collections_as_empty) {
                        small[small_len] = hash;
                        small_len += 1;
                    }
                }
            } else {
                if batch.capacity() == 0 {
                    batch.reserve_exact(KEY_HASH_BATCH);
                    hashes.extend_from_slice(&small[..small_len]);
                }
                batch.push(key);
                if batch.len() == KEY_HASH_BATCH {
                    hashes.extend(
                        batch
                            .drain(..)
                            .filter_map(|key| collapse_key_hash_of(&key, collections_as_empty)),
                    );
                }
            }
        }
        walk = rest;
        is_first = false;
    }
    if walk.ends_unpaired() {
        return Err(walk.malformed_member_error());
    }
    if let Some(last) = out.last() {
        if !trailing_element_gap_ok(last, b'}') {
            return Err(walk.malformed_member_error());
        }
    }
    // `keys_repeat`'s answer: it hashes the same keys, skipping the same ones, and asks the
    // same question of fewer than two fields. A wide object keeps the hashes that repeat, so
    // the collapse below decodes only the keys that carry one (#7311).
    if !collapse || out.len() < 2 {
        return Ok(out);
    }
    if out.len() <= SMALL_OBJECT_FIELDS {
        let small = &small[..small_len];
        let repeats = small
            .iter()
            .enumerate()
            .any(|(i, hash)| small[i + 1..].contains(hash));
        if repeats {
            // Every hash of so small an object, not only those that repeat: a superset only
            // decodes a few keys that occur once, and each of those keeps its place anyway.
            let mut shared = small.to_vec();
            shared.sort_unstable();
            let every_key = small.len() < out.len();
            return collapse_repeated_cursors(
                fields,
                out,
                &shared,
                every_key,
                collections_as_empty,
            );
        }
        return Ok(out);
    }
    hashes.extend(
        batch
            .drain(..)
            .filter_map(|key| collapse_key_hash_of(&key, collections_as_empty)),
    );
    // A key with no hash left no entry, which `collapse_repeated_cursors` has to know (#7311).
    let every_key = hashes.len() < out.len();
    let (shared, _) = repeated_hashes(hashes);
    if shared.is_empty() {
        return Ok(out);
    }
    collapse_repeated_cursors(fields, out, &shared, every_key, collections_as_empty)
}

/// The widest object whose key hashes [`effective_value_cursors_checked`] keeps on the stack.
///
/// They are compared pairwise (#7290). A record of a few fields is the common object, often met
/// by the million; allocating a hash list and a key batch for each one cost a third more
/// instructions than the field list did on one-field objects.
pub const SMALL_OBJECT_FIELDS: usize = 8;

/// How many keys [`effective_value_cursors_checked`] holds before hashing them: a few
/// kilobytes of decoded keys, so the batch stays in the first-level cache.
pub const KEY_HASH_BATCH: usize = 64;

/// A 64-bit key hash as its own `Hash` value, for a map keyed by [`key_hash`] (#7290).
#[derive(Default)]
struct KeyHashIdentity(u64);

impl core::hash::Hasher for KeyHashIdentity {
    fn finish(&self) -> u64 {
        self.0
    }

    // `u64`'s `Hash` calls `write_u64` alone; this is only the trait's required fallback.
    fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            self.0 = self.0.rotate_left(8) ^ u64::from(b); // patchcov: coverage tolerate-line reason="unreachable: the map is keyed by u64, whose Hash calls write_u64 (#7290)"
        }
    }

    fn write_u64(&mut self, n: u64) {
        self.0 = n;
    }
}

/// [`collapse_repeated`] over the value cursors of every field of `fields`, in document order
/// (#7290): the same keys (`key_str`), so the same first position and last value for each, and a
/// key that does not stringify kept where it stands. The keys come from a key-only walk, which
/// meets the fields `uncons` met in the same order (both read the format's one field walk, the
/// trait default delegating outright), and the survivors are compacted into `values` itself: a
/// field's slot is never after it. The caller has already walked and checked every member.
///
/// Only a key whose [`key_hash_of`] is in `shared` (sorted: the hashes that occur more than once)
/// is decoded and given a slot, through [`SharedKeySlots`]; every other field keeps its place, as
/// it would have anyway, since no other field has its key. `every_key` (some key has no hash: a
/// YAML complex key, an undecodable escape) decodes every key, as [`repeat_plan_checked`] does. Decoding and owning every key instead
/// held 7.1 M strings in two maps for one repeat in a 100 MB object (#7311). On an object that
/// repeats nearly every key the slots are what they were: found by hash and confirmed against
/// the first key that hash met, which against `collapse_repeated`'s `IndexMap<String, _>` (an
/// owned key and a SipHash per field) measured 3% faster on eight keys repeated over 100 MB.
#[cold]
#[inline(never)]
fn collapse_repeated_cursors<F: DocumentFields>(
    fields: &F,
    mut values: Vec<F::Cursor>,
    shared: &[u64],
    every_key: bool,
    collections_as_empty: bool,
) -> Result<Vec<F::Cursor>, EvalError> {
    let mut slots = SharedKeySlots::default();
    let mut kept = 0usize;
    let mut walk = fields.clone();
    let mut at = 0usize;
    while let Some((key, _cursor, rest)) = walk.uncons_key() {
        let value = values[at];
        match collapsing_key(&key, shared, every_key, collections_as_empty, |key| {
            collapse_key_hash_of(key, collections_as_empty)
        }) {
            Some(name) => match slots.slot(key_hash(name.as_bytes()), name, kept) {
                // The value this one shadows is read on its way out (#7427).
                Some(slot) => {
                    shadowed_value_ok(&values[slot])?;
                    values[slot] = value;
                }
                None => {
                    values[kept] = value;
                    kept += 1;
                }
            },
            None => {
                values[kept] = value;
                kept += 1;
            }
        }
        at += 1;
        walk = rest;
    }
    values.truncate(kept);
    Ok(values)
}

/// The collapsed field list, or `None` when no key repeats.
///
/// Lets a caller keep whatever zero-allocation fast path it already has for
/// the clean case -- the `LazyKeys` cons-list arms do exactly that -- and
/// pay for a `Vec` only on an object that actually carries a duplicate.
/// The probe itself goes through `census`, so answering `None` costs 8
/// bytes per field rather than a materialized field list.
pub fn collapsed_fields<F: DocumentFields>(
    fields: &F,
) -> Option<Vec<DocumentField<F::Value, F::Cursor>>> {
    if !census(fields).repeated {
        return None;
    }
    Some(collapse_repeated_keys(fields.all_fields()))
}

/// [`collapsed_fields`], but skipped outright when the mode doesn't
/// collapse (yq) -- the single guard the two positional `LazyKeys` arms
/// (`Index`, `Last`) both need before they can answer.
pub fn collapsed_fields_if<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Option<Vec<DocumentField<F::Value, F::Cursor>>> {
    if collapse {
        collapsed_fields(fields)
    } else {
        None
    }
}

/// An object's key cursors under the mode's duplicate-key rule, produced
/// one at a time (#1514).
///
/// "First occurrence wins" is an *online* rule -- every key already yielded
/// was a first occurrence -- so a consumer that only moves forward (the
/// `keys_unsorted` writers, `map`'s lazy pull, `.[]`) can stream straight
/// through instead of running the whole-object probe those paths used to
/// run before producing anything. On a wide object that probe was a second
/// full cons-list walk, and `uncons` is two BP sibling hops per field.
///
/// The [`KeyHashes`] probe rides along with the walk. A repeated hash hands
/// the object to `collapse_confirmed_repeat`, which decides on the keys
/// themselves:
///
/// - A genuine collapse — the remainder switches to the exact collapsed
///   list, resuming at the count already yielded, which lines up because
///   the collapsed list opens with those same first occurrences.
/// - A 64-bit hash collision, no real duplicate — the answer covers the
///   whole object, so the probe retires rather than firing again at the
///   next one.
///
/// `collapse` false (yq) carries no probe state at all and is the plain
/// cons-list walk it always was.
///
/// Key and cursor pairs for the confirmed-collapse case below -- factored
/// out into its own alias since `Option<Box<Vec<(F::Value, F::Cursor)>>>`
/// trips `clippy::type_complexity` as an inline field type.
type CollapsedKeys<F> = Vec<(<F as DocumentFields>::Value, <F as DocumentFields>::Cursor)>;

#[derive(Clone)]
pub struct DistinctKeyCursors<F: DocumentFields> {
    /// The fields still to walk.
    rest: F,
    /// The object as a whole, for the exact resolution above. A `F` is a
    /// cursor position, so this is a copy of a couple of machine words.
    all: F,
    /// Hashes of the keys yielded so far, while the rule is in force and
    /// the object is not yet proved clean. Deliberately **not** boxed
    /// (#1973 code review): unlike `collapsed` below, this is constructed
    /// eagerly in [`new`](Self::new) for every jq-mode walk (`collapse`
    /// true is the default), not lazily once a duplicate is actually
    /// found -- `KeyHashes::new()` itself is genuinely free (an empty
    /// `Vec` allocates nothing until its first insertion), but wrapping it
    /// in a `Box` would force a heap allocation for the `KeyHashes`
    /// struct itself on every single call, regardless of whether the
    /// object ever has a duplicate key. That would add a real,
    /// unconditional per-object allocation to `keys_unsorted`/`.[]`-style
    /// hot paths this codebase has otherwise gone out of its way to keep
    /// allocation-free (see `KeyHashes::slots`'s own doc comment, and the
    /// O5 optimization, #1599/#1606/#1609) in exchange for shrinking a
    /// struct that is not on those same hot paths' critical dimension.
    seen: Option<KeyHashes>,
    /// How many cursors have gone out, which is where `collapsed` resumes.
    yielded: usize,
    /// The exact collapsed key list, once a repeat is confirmed. Key and
    /// cursor only -- this iterator never reads a field's value, so
    /// `collapse_confirmed_repeat` never materializes one (#1514 review).
    /// Boxed (#1973): unlike `seen` above, this is only ever set to `Some`
    /// once a repeat is already confirmed (`collapse_confirmed_repeat` has
    /// already run its own `IndexMap`/`Vec` allocations by that point), so
    /// the one extra box here is genuinely free on every walk that never
    /// collapses -- already niche-optimized as `Option<Vec<_>>`, wrapping
    /// it in a `Box` before niching only removes the `Vec`'s own three
    /// machine words from every instance that stays `None`.
    collapsed: Option<Box<CollapsedKeys<F>>>,
    /// Whether the walk ran out on an unpaired child (#1194). Recorded as
    /// the walk discovers it, because neither branch can answer afterwards:
    /// `rest` is exhausted on one and stale mid-object on the other.
    ended_unpaired: bool,
    /// How many fields this walk has examined in raw document order --
    /// distinct from `yielded`, which undercounts once a repeat starts
    /// collapsing. Used only to know whether the *next* field is the
    /// object's first, for #1677's comma check.
    walked: usize,
    /// Whether any field this walk has examined had a malformed `,`/`:`
    /// delimiter (#1677). Same "ask only once exhausted" contract as
    /// [`ended_unpaired`](Self::ended_unpaired), and for the same reason:
    /// answering up front would cost a second walk.
    delimiter_fault: bool,
    /// The textually **last** field's own key cursor, in raw document
    /// order -- independent of which key this walk actually *yielded*
    /// last, which under a confirmed collapse (#1385) is whichever key's
    /// first occurrence happens to sort last among survivors, not
    /// whichever field sits last in the source text (#2261).
    ///
    /// Updated on every field the raw `self.rest`-based walk examines
    /// (before this walk has proved a repeat exists), and overwritten
    /// wholesale from [`ConfirmedRepeat::last_key_cursor`] the moment a
    /// repeat *is* confirmed -- that re-walk covers the whole object from
    /// its own start, so its answer is already final and needs no further
    /// updates from the collapsed-list branch afterwards (which never
    /// touches `self.rest` again). A hash collision with no real repeat
    /// leaves `self.rest` in charge again, and this field simply keeps
    /// updating as normal until the true end.
    last_key_cursor: Option<F::Cursor>,
}

impl<F: DocumentFields> DistinctKeyCursors<F> {
    /// Walk `fields`, collapsing a repeated key onto its first occurrence
    /// when `collapse`.
    pub fn new(fields: &F, collapse: bool) -> Self {
        Self {
            rest: fields.clone(),
            all: fields.clone(),
            seen: collapse.then(KeyHashes::new),
            yielded: 0,
            collapsed: None,
            ended_unpaired: false,
            walked: 0,
            delimiter_fault: false,
            last_key_cursor: None,
        }
    }

    /// Whether any field this walk has examined had a malformed `,`/`:`
    /// delimiter (#1677) -- see [`ended_unpaired`](Self::ended_unpaired)
    /// for the "only meaningful once exhausted" contract this shares.
    pub fn delimiter_fault(&self) -> bool {
        self.delimiter_fault
    }

    /// Whether the object ends on a child with no sibling to pair as its
    /// value -- structurally malformed JSON the semi-index accepted (#1194).
    ///
    /// **Only meaningful once the iterator is exhausted**, since that is
    /// when the walk finds out; it reads `false` until then. A streaming
    /// consumer therefore learns this *after* writing its keys, which is
    /// the deliberate trade: answering up front would cost a second walk
    /// over every key, and `keys_unsorted` over a 2 MB `wide` document is
    /// one of the six workloads `scripts/perf-guard.py` pins precisely
    /// because it is sensitive to that.
    ///
    /// Always `false` for a format whose parser validates (everything but
    /// JSON), via [`DocumentFields::ends_unpaired`]'s default.
    pub fn ended_unpaired(&self) -> bool {
        self.ended_unpaired
    }

    /// Either #1194 fault together: [`ended_unpaired`](Self::ended_unpaired)
    /// or [`delimiter_fault`](Self::delimiter_fault). One definition of the
    /// combined check, so a caller can't correctly check one half and
    /// forget the other -- #1956 was exactly that: two call sites checking
    /// `ended_unpaired()` alone, missing the `delimiter_fault()` sibling
    /// three others already had. Same "only meaningful once exhausted"
    /// contract as both halves individually.
    pub fn is_malformed(&self) -> bool {
        self.ended_unpaired() || self.delimiter_fault()
    }

    /// The error to raise once [`is_malformed`](Self::is_malformed) is
    /// `true` -- delegates to the whole object's own `all` copy rather than
    /// `rest` (stale mid-object on one #1194 shape, already exhausted on the
    /// other), so a caller holding only this walk and no separate `F` of its
    /// own (`LazySource::Keys`, #1956) can still build the right error.
    pub fn malformed_member_error(&self) -> EvalError {
        self.all.malformed_member_error()
    }

    /// Whether a trailing stray `,` (`{"a":1,}`) sits between the object's
    /// textually last field's own value and `close_char` (`}`) -- #2261.
    ///
    /// **Only meaningful once the iterator is exhausted and
    /// [`is_malformed`](Self::is_malformed) has already answered `false`**,
    /// the same contract [`ended_unpaired`](Self::ended_unpaired)/
    /// [`delimiter_fault`](Self::delimiter_fault) share -- an object this
    /// walk never actually finished walking (an early-stopped consumer, or
    /// one this same walk already flagged malformed for an unrelated
    /// reason) has no reliable "last field" answer to check yet.
    ///
    /// `last_key_cursor` (this struct's own private field) tracks the key;
    /// see `last_field_trailing_gap_ok` (#2307) for how the value cursor
    /// this check needs is derived from it.
    pub fn trailing_gap_ok(&self, close_char: u8) -> bool {
        last_field_trailing_gap_ok(self.last_key_cursor, close_char)
    }
}

impl<F: DocumentFields> Iterator for DistinctKeyCursors<F> {
    /// The key *and* a cursor to it. Both, because every consumer wants
    /// the key itself, and re-deriving it from the cursor materializes a
    /// second time what the walk has already built (#1514).
    type Item = (F::Value, F::Cursor);

    fn next(&mut self) -> Option<Self::Item> {
        if let Some(collapsed) = &self.collapsed {
            let (key, cursor) = collapsed.get(self.yielded)?;
            self.yielded += 1;
            return Some((key.clone(), *cursor));
        }
        let Some((key, key_cursor, tail)) = self.rest.uncons_key() else {
            // Exhaustion and "the last child never got a value" are the
            // same `None` from `uncons_key`. Ask now, while `rest` still
            // holds the list the walk stopped on -- this is the only
            // moment the two can be told apart (#1194).
            self.ended_unpaired = self.rest.ends_unpaired();
            return None;
        };
        self.rest = tail;
        // #2261: recorded for every field this raw walk examines, in
        // document order -- overwritten wholesale below the moment a
        // repeat is confirmed, from a re-walk that already knows the true
        // answer regardless of where in the object *this* walk currently
        // stands.
        self.last_key_cursor = Some(key_cursor);
        // #1677: checked for every field examined, in raw document order,
        // before any collapse decision -- a comma/colon fault must surface
        // even for a field a later duplicate ends up collapsing away.
        let is_first = self.walked == 0;
        self.walked += 1;
        // The probe below hashes this same key, so when there is a probe the
        // one scan that finds the key's closing quote answers both that and
        // the `:` check (#3343); without one (`collapse` is off, or the
        // probe has retired) there is no hash to share a scan with.
        let (hash, key_end) = if self.seen.is_some() {
            key_hash_and_end_of(&key)
        } else {
            (None, key.text_end())
        };
        if !key_delimiter_ok::<F>(&key, &key_cursor, is_first)
            || !colon_after_key_end_ok::<F>(key_end, &key_cursor)
        {
            self.delimiter_fault = true;
        }
        // #1588: the probe table has filled to `KeyHashes::MAX_SLOTS` and
        // would otherwise double again. Settle the whole object here
        // instead, once, in the batch shape -- 8 bytes per key against the
        // table's 24-38, and freed the moment it answers. Checked *before*
        // the probe below, not after: past saturation `KeyHashes::insert`
        // degrades to an unconditional conservative `true`, which would send
        // a very wide object into `collapse_confirmed_repeat` and its owned
        // `String` per field, the one outcome costlier than the table.
        //
        // Either answer covers the entire object, including the fields this
        // walk has not reached, so neither leaves a later key unchecked.
        // The two arms are mutually exclusive: a saturated table settles this
        // key through the seed instead of probing it, and comes back with the
        // whole object's answer; an unsaturated one probes exactly as before.
        let repeat = if self.seen.as_ref().is_some_and(KeyHashes::saturated) {
            // The table is not thrown away and re-derived: it already holds
            // every hash this walk has seen, so it *seeds* the batch list and
            // the walk covers only what is left. That is what keeps the band
            // above the ceiling affordable -- re-walking the whole object
            // instead measured +20.5% at twice the ceiling on ARM, where this
            // measures +4.0% and x86 measures -8.1% (see
            // `KeyHashes::MAX_SLOTS` for the table).
            let seen = self.seen.take().expect("the check above found one");
            // `self.seen` stays `None` from the `take` above, which is exactly
            // the retirement the no-real-duplicate arm below performs, and
            // sound for the same reason: the answer covers the whole object.
            // `key` is handed over rather than probed -- it is the one field
            // belonging to neither the seed nor the remaining walk.
            object_keys_repeat(seen.into_hashes(), &key, &self.rest)
        } else {
            self.seen
                .as_mut()
                .is_some_and(|seen| hash.is_some_and(|hash| seen.insert(hash)))
        };
        if repeat {
            let confirmed = collapse_confirmed_repeat(&self.all);
            // #2261: `confirmed`'s own walk starts from `self.all` (the
            // object's very beginning) and runs to its true end regardless
            // of collapsing, so its answer is authoritative -- unlike
            // `self.rest`'s own remaining walk, which (on a genuine
            // collapse, just below) stops advancing once this arm switches
            // to serving the pre-resolved `collapsed` list instead, and so
            // would otherwise leave `last_key_cursor` stuck on whichever
            // field happened to trigger this detection rather than the
            // object's real last one.
            self.last_key_cursor = confirmed.last_key_cursor;
            // Recorded here as well as at exhaustion above: on the
            // collapsing branch below `rest` stops mid-object and never
            // reaches the `None` arm, so that arm would never see the
            // orphan. `confirmed` covers the whole object, so it can.
            self.ended_unpaired = confirmed.ends_unpaired;
            self.delimiter_fault |= confirmed.delimiter_fault;
            let ConfirmedRepeat { keys, total, .. } = confirmed;
            if keys.len() < total {
                self.collapsed = Some(Box::new(keys));
                self.seen = None;
                // Resumes at `yielded`, which the collapsed list's own
                // prefix matches: every key emitted so far was a first
                // occurrence, and collapsing keeps those in place.
                return self.next();
            }
            // A 64-bit hash collision, not a real duplicate: nothing
            // collapsed, so the answer covers the whole object and the
            // probe retires rather than firing again at the next one.
            self.seen = None;
        }
        self.yielded += 1;
        Some((key, key_cursor))
    }
}

/// The exact collapsed key list for an object [`DistinctKeyCursors`] has
/// already flagged as a probable repeat via its hash probe.
///
/// Unlike [`collapsed_fields`] (used by the `.[] | map` collapse path in
/// `eval_generic.rs`, which needs `value_cursor` too), this never
/// materializes a field's value -- `DistinctKeyCursors` only ever reads the
/// key -- and it skips `collapsed_fields`'s own [`census`] pre-check
/// entirely: the caller already knows a repeat is likely, so re-deriving
/// "is this object actually repeated?" first is redundant work whose answer
/// this caller doesn't need. A genuine hash collision (no real repeat)
/// still resolves correctly here -- the caller sees `collapsed.len() ==
/// total` in that case, exactly what `census`'s own exact check would have
/// reported, just discovered post hoc instead of as a separate pass.
///
/// This turns the up-to-three full-object walks `collapsed_fields` +
/// `census` would otherwise run (hash-collect, conditional exact-collision
/// narrowing, then a value-materializing `all_fields()` walk) into one
/// key-only walk (#1514 review).
fn collapse_confirmed_repeat<F: DocumentFields>(fields: &F) -> ConfirmedRepeat<F> {
    let mut slot_of: IndexMap<String, usize> = IndexMap::new();
    let mut out: Vec<(F::Value, F::Cursor)> = Vec::new();
    let mut total = 0usize;
    let mut delimiter_fault = false;
    let mut last_key_cursor: Option<F::Cursor> = None;
    let mut walk = fields.clone();
    let mut is_first = true;
    while let Some((key, key_cursor, rest)) = walk.uncons_key() {
        total += 1;
        // #2261: recorded in raw document order regardless of which slot
        // this key ends up collapsing into -- the caller needs the
        // object's real last field, not whichever key this walk last
        // *inserted or updated* in `out` (order that already differs from
        // document order once collapsing runs, see `DistinctKeyCursors`'s
        // own `last_key_cursor` doc comment).
        last_key_cursor = Some(key_cursor);
        // #1677: re-walks the whole object from the start, so this repeats
        // a check `DistinctKeyCursors::next` already ran on fields before
        // the repeat was confirmed -- negligible next to this function's
        // own re-walk, which only runs once a duplicate is confirmed.
        if !key_delimiter_ok::<F>(&key, &key_cursor, is_first)
            || !key_only_value_delimiter_ok::<F>(&key, &key_cursor)
        {
            delimiter_fault = true;
        }
        match key.key_string().map(Cow::into_owned) {
            Some(k) => match slot_of.get(&k) {
                Some(&slot) => out[slot] = (key, key_cursor),
                None => {
                    slot_of.insert(k, out.len());
                    out.push((key, key_cursor));
                }
            },
            // Same "no name to collapse on, keep it where it stands"
            // handling as `collapse_repeated` (#1385 review).
            None => out.push((key, key_cursor)),
        }
        walk = rest;
        is_first = false;
    }
    ConfirmedRepeat {
        // `walk` is the list this loop *finished* on, which is the only
        // list `ends_unpaired` answers for (#1194). Free here: the walk had
        // to run anyway to collapse the duplicate.
        ends_unpaired: walk.ends_unpaired(),
        delimiter_fault,
        keys: out,
        total,
        last_key_cursor,
    }
}

/// What [`collapse_confirmed_repeat`]'s single walk learned about an object.
///
/// A struct rather than the tuple this used to return: three unrelated
/// answers ride out of one walk, and naming them is what let the third be
/// added without a `clippy::type_complexity` waiver.
struct ConfirmedRepeat<F: DocumentFields> {
    /// The collapsed key list, first occurrence of each key in place.
    keys: Vec<(F::Value, F::Cursor)>,
    /// How many fields the walk actually saw, collapsed or not. Equal to
    /// `keys.len()` exactly when nothing collapsed -- the signature of a
    /// 64-bit hash collision rather than a real duplicate.
    total: usize,
    /// Whether the walk ran out on an unpaired child (#1194).
    ends_unpaired: bool,
    /// Whether any field had a malformed `,`/`:` delimiter (#1677).
    delimiter_fault: bool,
    /// The textually last field's own key cursor (#2261) -- see
    /// [`DistinctKeyCursors::last_key_cursor`]'s own doc comment for why
    /// this must come from this whole-object re-walk rather than from
    /// whichever key `keys`/`out` above last inserted or updated.
    last_key_cursor: Option<F::Cursor>,
}

/// Collapse fields known to contain at least one repeated key.
///
/// Linear in the field count: the surviving slot for each key is looked up
/// through an `IndexMap`, never by scanning the keys accepted so far. A
/// scan would be quadratic, and a single duplicate in a wide object is a
/// perfectly ordinary input -- 100K keys took 8.5 s that way against
/// 0.02 s for not collapsing at all.
///
/// Every value a later occurrence shadows is checked by [`shadowed_value_ok`]
/// on its way out (#7427): the caller reads the values the list holds, and
/// jq parses the ones it drops.
fn collapse_repeated<V: DocumentValue, C: DocumentCursor>(
    all: Vec<DocumentField<V, C>>,
) -> Result<Vec<DocumentField<V, C>>, EvalError> {
    collapse_repeated_with(all, false, shadowed_value_ok)
}

/// [`collapse_repeated`] for a caller that reads only the keys the list holds
/// (`keys_unsorted[n]`), which leaves every value unread, a shadowed one included.
fn collapse_repeated_keys<V: DocumentValue, C: DocumentCursor>(
    all: Vec<DocumentField<V, C>>,
) -> Vec<DocumentField<V, C>> {
    match collapse_repeated_with(all, false, |_: &C| Ok::<(), core::convert::Infallible>(())) {
        Ok(out) => out,
        Err(never) => match never {},
    }
}

/// [`collapse_repeated`]'s walk, handing each value a later occurrence of its
/// key shadows to `shadowed` before it is dropped.
fn collapse_repeated_with<V: DocumentValue, C: DocumentCursor, E>(
    all: Vec<DocumentField<V, C>>,
    collections_as_empty: bool,
    mut shadowed: impl FnMut(&C) -> Result<(), E>,
) -> Result<Vec<DocumentField<V, C>>, E> {
    // "First position, last value": the slot is claimed by the first
    // occurrence and overwritten by every later one.
    let mut slot_of: IndexMap<String, usize> = IndexMap::new();
    let mut out: Vec<DocumentField<V, C>> = Vec::with_capacity(all.len());
    for field in all {
        let key = collapse_key_str(&field.key, collections_as_empty).map(Cow::into_owned);
        match key {
            Some(key) => match slot_of.get(&key) {
                Some(&slot) => {
                    shadowed(&out[slot].value_cursor)?;
                    out[slot] = field;
                }
                None => {
                    slot_of.insert(key, out.len());
                    out.push(field);
                }
            },
            // A key that does not stringify has no name to collapse on, so
            // it is kept where it stands rather than dropped. Dropping it
            // silently deleted the field from output (#1385 review).
            None => out.push(field),
        }
    }
    Ok(out)
}

/// Whether the value a later occurrence of its key shadows is well formed, for a
/// collapse whose caller reads the values it keeps (#7427).
///
/// jq parses an object whole before it keeps the last value of a repeated key, so
/// a malformed value under an earlier occurrence (`{"a":tru,"a":1}`) is its parse
/// error whatever the filter. A walk that reads every value it keeps reads the
/// one it drops through here, with [`validate_cursor`](super::eval_generic::validate_cursor)'s
/// checks, so that `.`, `.[]` and `to_entries` refuse what `tojson` refuses. Only a
/// format whose index accepts malformed text (JSON: [`DocumentCursor::HAS_DELIMITER_CHECKS`])
/// has a value to check; a YAML parser has refused one already.
///
/// Called only once a key is known to repeat, so an object that repeats nothing
/// never reaches it.
#[cold]
#[inline(never)]
pub(crate) fn shadowed_value_ok<C: DocumentCursor>(value: &C) -> Result<(), EvalError> {
    if !C::HAS_DELIMITER_CHECKS {
        return Ok(());
    }
    super::eval_generic::validate_cursor::<super::JqSemantics, C>(value)
}

/// The field count an object presents under the mode's duplicate-key rule.
///
/// `collapse` false is the plain field count; true counts distinct keys --
/// via `census`, so it never materializes the field list.
pub fn effective_len<F: DocumentFields>(fields: &F, collapse: bool) -> usize {
    if !collapse {
        return fields.len();
    }
    census(fields).effective_len()
}

/// [`effective_len`], refusing an object whose members the format's grammar
/// never allowed (#1194).
///
/// The count and the check come out of **one** walk, which is the whole
/// point of putting the check here rather than in front of the call: both
/// spellings of this question -- `length` and `keys | length` -- reach
/// `effective_len`, and a caller-side pre-check both doubled the work and
/// covered only the first spelling, leaving `{invalid} | length` erroring
/// while `{invalid} | keys | length` answered `0`.
///
/// [`effective_len`] itself stays infallible for its one remaining caller,
/// `lazy.rs`'s `JqValue::length` (`LazyKeysArray` arm) -- `eval.rs`'s own
/// `builtin_length` used to be a second infallible caller, but #2293
/// switched it to this checked sibling, closing the same #2261
/// trailing-comma gap `eval_generic.rs`'s own `length` arm already had.
pub fn effective_len_checked<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<usize, EvalError> {
    if !collapse {
        return checked_len(fields);
    }
    let census = census(fields);
    if census.malformed {
        return Err(fields.malformed_member_error());
    }
    Ok(census.effective_len())
}

/// The plain field count, refusing a malformed member as it goes.
///
/// The no-collapse counterpart of the [`census`] path above, and likewise
/// one walk rather than two: this *replaces* [`DocumentFields::len`]'s own
/// walk instead of preceding it, and walks with `uncons_key` where `len`
/// walks with `uncons`, so it materializes no value cursor (#1514).
fn checked_len<F: DocumentFields>(fields: &F) -> Result<usize, EvalError> {
    let mut count = 0usize;
    let mut walk = fields.clone();
    let mut is_first = true;
    let mut last_key_cursor: Option<F::Cursor> = None;
    while let Some((key, cursor, rest)) = walk.uncons_key() {
        if key_is_malformed(&key) {
            return Err(walk.malformed_member_error());
        }
        // #1677: same cheap forward-scan checks as `census`'s own walk above.
        if !key_delimiter_ok::<F>(&key, &cursor, is_first)
            || !key_only_value_delimiter_ok::<F>(&key, &cursor)
        {
            return Err(walk.malformed_member_error());
        }
        count += 1;
        last_key_cursor = Some(cursor);
        walk = rest;
        is_first = false;
    }
    if walk.ends_unpaired() {
        return Err(walk.malformed_member_error());
    }
    // #2307: trailing stray comma after a real last field (`{"a":1,}`) --
    // same gap, same fix as `census` above; see `last_field_trailing_gap_ok`.
    // `fields`, not `walk` (unlike every error return above): `walk`'s own
    // `key_cursor` is already `None` here (the walk just exhausted), which
    // would fall back to `malformed_member_error`'s generic "Invalid JSON
    // text" wording instead of the specific, re-validated message `fields`
    // (still holding its original cursor) produces -- `JsonFields::text()`
    // reads the whole document regardless of position, so this costs
    // nothing, only picks the more precise of two equally-cheap cursors.
    if !last_field_trailing_gap_ok(last_key_cursor, b'}') {
        return Err(fields.malformed_member_error());
    }
    Ok(count)
}

/// An object's field names under the mode's duplicate-key rule, in
/// document order (first position of each key).
///
/// Walks [`DistinctKeyCursors`] rather than hashing `fields.keys()`'s own
/// output: collapsing on the *materialized strings* would be unsafe once a
/// decode-failure key can produce a non-`None` `key_display_string`
/// fallback (#1642) -- two different such keys can share a fallback
/// spelling and must still never collapse into one (#1385).
/// `DistinctKeyCursors` already gets this right, by deciding collapse from
/// `key_hash_of`/[`key_string`](DocumentValue::key_string) -- both `None`,
/// hence "never a duplicate", for exactly a decode-failure key -- *before*
/// any display fallback is ever applied.
pub fn effective_keys<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<Vec<String>, EvalError> {
    let mut keys = Vec::new();
    let mut cursors = DistinctKeyCursors::new(fields, collapse);
    for (key, _cursor) in cursors.by_ref() {
        let Some(key) = key_display_string(&key) else {
            return Err(fields.malformed_member_error());
        };
        keys.push(key.into_owned());
    }
    // #1677: same malformed-delimiter check `distinct_key_cursors`
    // (`eval_generic.rs`) applies to its own `DistinctKeyCursors` walk --
    // this one just never got wired to it when #1642 rewrote this function
    // onto `DistinctKeyCursors` on `main`, ahead of this check existing.
    if cursors.is_malformed() {
        return Err(fields.malformed_member_error());
    }
    // #2261: trailing stray comma after a real last key (`{"a":1,}`) --
    // `DistinctKeyCursors::trailing_gap_ok` resolves it from the key cursor
    // this walk already retained, an O(1) `next_sibling()` hop rather than
    // a further walk.
    if !cursors.trailing_gap_ok(b'}') {
        return Err(fields.malformed_member_error());
    }
    Ok(keys)
}

/// [`DocumentFields::find_cursors_counted`] a name at a time (#7260).
///
/// Each name's [`find_cursor_counted`](DocumentFields::find_cursor_counted), stopping at the first
/// error: the trait's default, and JSON's answer for more names than its one walk takes.
pub fn find_cursors_one_by_one<F: DocumentFields>(
    fields: &F,
    names: &[&str],
    found: &mut [Option<F::Cursor>],
) -> (Result<(), EvalError>, usize) {
    let mut walked = 0;
    for (name, slot) in names.iter().zip(found.iter_mut()) {
        let (answer, count) = fields.find_cursor_counted(name);
        match answer {
            Ok(cursor) => *slot = cursor,
            Err(err) => return (Err(err), 0),
        }
        walked = count;
    }
    (Ok(()), walked)
}

/// [`effective_keys`], sorted: jq's `keys` of an object (#7260).
///
/// With `collapse`, an object whose every key is a string with no escape is walked without the
/// hash probe [`DistinctKeyCursors`] runs to collapse a repeat as it goes: sorting puts a repeat
/// next to itself, and such a key is its own decoded text, so dropping a neighbour equal to the
/// one before it leaves what collapsing and then sorting leaves. The walk makes the checks the
/// collapsing walk makes of every member (the `,`/`:` gaps, an unpaired last child, the gap after
/// the last member) and raises what [`effective_keys`] raises. An object with any other key (an
/// escape, which may decode like another key; a key that does not decode, which never collapses;
/// one that is not a string) is [`effective_keys`]'s, as is every walk without `collapse`.
pub fn sorted_effective_keys<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<Vec<String>, EvalError> {
    if collapse {
        if let Some(keys) = plain_sorted_keys(fields) {
            return keys;
        }
    }
    let mut keys = effective_keys(fields, collapse)?;
    keys.sort();
    Ok(keys)
}

/// [`effective_keys`] returning [`SharableString`](super::value::SharableString) keys so short
/// keys (`<= 23` bytes) stay inline without heap allocation.
pub fn effective_keys_shared<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<Vec<super::value::SharableString>, EvalError> {
    let mut keys = Vec::new();
    let mut cursors = DistinctKeyCursors::new(fields, collapse);
    for (key, _cursor) in cursors.by_ref() {
        let Some(key) = key_display_string(&key) else {
            return Err(fields.malformed_member_error());
        };
        keys.push(super::value::SharableString::from(key));
    }
    if cursors.is_malformed() {
        return Err(fields.malformed_member_error());
    }
    if !cursors.trailing_gap_ok(b'}') {
        return Err(fields.malformed_member_error());
    }
    Ok(keys)
}

/// [`sorted_effective_keys`] returning [`SharableString`](super::value::SharableString) keys so
/// short keys stay inline without heap allocation and sort cache-locally.
pub fn sorted_effective_keys_shared<F: DocumentFields>(
    fields: &F,
    collapse: bool,
) -> Result<Vec<super::value::SharableString>, EvalError> {
    if collapse {
        if let Some(keys) = plain_sorted_keys_shared(fields) {
            return keys;
        }
    }
    let mut keys = effective_keys_shared(fields, collapse)?;
    keys.sort_unstable();
    Ok(keys)
}

fn plain_sorted_keys_shared<F: DocumentFields>(
    fields: &F,
) -> Option<Result<Vec<super::value::SharableString>, EvalError>> {
    let mut keys: Vec<super::value::SharableString> = Vec::new();
    let mut cursors = DistinctKeyCursors::new(fields, false);
    for (key, _) in cursors.by_ref() {
        let text = core::str::from_utf8(key.key_raw_unescaped_with_end()?.0).ok()?;
        keys.push(super::value::SharableString::from(text));
    }
    if cursors.is_malformed() || !cursors.trailing_gap_ok(b'}') {
        return Some(Err(fields.malformed_member_error()));
    }
    keys.sort_unstable();
    keys.dedup();
    Some(Ok(keys))
}

/// [`sorted_effective_keys`]' walk of an object whose keys are all escape-free strings, or `None`
/// at the first key that is not one.
fn plain_sorted_keys<F: DocumentFields>(fields: &F) -> Option<Result<Vec<String>, EvalError>> {
    let mut keys: Vec<String> = Vec::new();
    let mut cursors = DistinctKeyCursors::new(fields, false);
    for (key, _) in cursors.by_ref() {
        // `_with_end`: it declines an unterminated span, where the plain span would hand back a
        // text the key does not hold.
        let text = core::str::from_utf8(key.key_raw_unescaped_with_end()?.0).ok()?;
        keys.push(String::from(text));
    }
    if cursors.is_malformed() || !cursors.trailing_gap_ok(b'}') {
        return Some(Err(fields.malformed_member_error()));
    }
    keys.sort_unstable();
    keys.dedup();
    Some(Ok(keys))
}

/// A single field from an object.
#[derive(Clone)]
pub struct DocumentField<V, C> {
    /// The field key.
    pub key: V,
    /// The field value.
    pub value: V,
    /// Cursor to the key (for lazy key-array navigation, e.g. `keys_unsorted`).
    pub key_cursor: C,
    /// Cursor to the value (for efficient sub-navigation).
    pub value_cursor: C,
}

impl<V: DocumentValue, C: DocumentCursor> DocumentField<V, C> {
    /// Get the key as a string.
    ///
    /// Uses [`DocumentValue::key_string`] so non-string keys (YAML alias or
    /// complex keys) stringify rather than dropping the entry (issue #222).
    pub fn key_str(&self) -> Option<Cow<'_, str>> {
        self.key.key_string()
    }

    /// Whether both delimiters around this member are well-formed:
    /// nothing before the key if it is the object's first, exactly one `,`
    /// otherwise, and exactly one `:` before the value (#1677).
    ///
    /// The `bool` half of [`checked_key`](Self::checked_key), split out for
    /// the walks that cannot take the whole of it (#1803):
    ///
    /// - [`DocumentFields::keys`] and `effective_fields_checked` resolve
    ///   their keys with [`key_display_string`]/`key_is_malformed` (the
    ///   latter private, not linkable here) and
    ///   hold no `IndexMap` for the #1642 collision guard to check against.
    /// - `eval_generic`'s validate-only walk (a private function, not
    ///   linkable here) builds its #1642 collision map *lazily*, from the
    ///   first undecodable key onward: eagerly resolving a display `String`
    ///   per key is what made `path(.[0])` over a 1,000,000-object array
    ///   cost 577 ms against 50 ms (#2061). This half allocates nothing, so
    ///   that walk can adopt the delimiter rules without the key rules --
    ///   which is what #2349 needed, and why the split exists.
    ///
    /// Free for every caller: a full [`DocumentFields::uncons`] walk has
    /// already resolved both key and value, so each check reuses an
    /// existing decode (`text_start`) rather than deriving a position. Every
    /// check is a no-op for YAML, whose parser validates delimiters as it
    /// goes, so [`DocumentCursor::preceding_delimiter_ok`]'s `true`-returning
    /// default stands and the whole conjunction folds away.
    pub fn delimiters_ok<F>(&self, is_first: bool) -> bool
    where
        F: DocumentFields<Value = V, Cursor = C>,
    {
        member_delimiters_ok::<F>(
            &self.key,
            &self.key_cursor,
            Some(&self.value),
            &self.value_cursor,
            is_first,
        )
    }

    /// Resolves this member's display key and validates the delimiters
    /// around it, as the one definition every object walk shares (#1803).
    ///
    /// `Ok(key)` is the string to insert; every failure mode raises, and a
    /// caller has nothing left to decide:
    ///
    /// - A key that will not **decode** (#1247/#1385) is preserved via its
    ///   lossily-decoded raw source span rather than raised on (#1642),
    ///   matching `length`/`keys_unsorted`/`.`.
    /// - A key that will not **stringify at all** -- a key JSON's grammar
    ///   never allowed (`{123: 1}`), which the semi-index accepted because
    ///   `:` and `,` mean the same nothing to it -- is a different,
    ///   structural fault and raises (#1194). Dropping the field silently
    ///   is the disagreement #1385's postmortem names as the thing to avoid.
    /// - Two colliding decode-failure spellings raise rather than one
    ///   silently overwriting the other in `map` (#1642's [`DisplayKeyGuard`]).
    /// - A missing or doubled `,` before the key, or `:` before the value,
    ///   raises (#1677) -- free here, since a full [`DocumentFields::uncons`]
    ///   walk has already resolved both.
    ///
    /// # Why this is a shared method and not five hand-copied blocks
    ///
    /// It was five hand-copied blocks, and the set drifted three times:
    /// #1677 reached some sites, #2211 two, #2243/#2262 five, each round
    /// leaving a sibling behind (#1975 found this walk missing from the CLI
    /// bridge; #2349 fixed the validate-only walk's own delimiter gap,
    /// directly via `key_delimiter_ok`/`value_delimiter_ok` rather than
    /// through this method -- see `push_generic_document_validation_error`'s
    /// own STYLE-0013 note for why it still can't take the key half).
    /// `resolve_display_key`'s own doc already tracked the key half as a
    /// recurring cost; this method covers the delimiter half with it, so a
    /// future rule lands in one place. Enforced by STYLE-0013.
    ///
    /// Generic over `F: DocumentFields` rather than taking the pieces
    /// separately, for the same reason [`key_delimiter_ok`] is: naming `F`
    /// sidesteps needing `DocumentFields` to bind `Self::Cursor` to
    /// `Self::Value::Cursor`, which it does not. `F` is inferred from
    /// `fields`, so call sites lose the fully-qualified
    /// `::<<C::Value as DocumentValue>::Fields>` spelling entirely.
    pub fn checked_key<S: EvalSemantics, F, M: KeyedMap + ?Sized>(
        &self,
        fields: &F,
        map: &M,
        guard: &mut DisplayKeyGuard,
        is_first: bool,
    ) -> Result<String, EvalError>
    where
        F: DocumentFields<Value = V, Cursor = C>,
    {
        checked_cursors_key::<S, F, M>(
            &self.key,
            &self.key_cursor,
            Some(&self.value),
            &self.value_cursor,
            fields,
            map,
            guard,
            is_first,
        )
    }

    /// [`checked_key`](Self::checked_key) for a walk that keeps no members
    /// (`validate_cursor`, #3478): the same rules, in the same order, but the
    /// #1642 collision map is [`LazyKeyLedger`]'s, built only once an
    /// undecodable key appears, so a well-formed object allocates nothing per
    /// key.
    ///
    /// `fields` is the list at this member (for the malformed-member error),
    /// `first` yields the object's own first list (asked for at most once,
    /// and only when the ledger has to seed itself) and `consumed` is how many
    /// members precede this one. STYLE-0013:
    /// the delimiter half is [`delimiters_ok`](Self::delimiters_ok), not a
    /// copy.
    pub fn checked_key_lazy<S: EvalSemantics, F>(
        &self,
        fields: &F,
        first: impl FnOnce() -> Option<F>,
        consumed: usize,
        ledger: &mut LazyKeyLedger,
    ) -> Result<(), EvalError>
    where
        F: DocumentFields<Value = V, Cursor = C>,
    {
        checked_cursors_key_lazy::<S, F>(
            &self.key,
            &self.key_cursor,
            Some(&self.value),
            &self.value_cursor,
            fields,
            first,
            consumed,
            ledger,
        )
    }
}

/// [`DocumentField::delimiters_ok`] for a walk holding cursors
/// ([`DocumentFields::uncons_cursors`]) rather than a [`DocumentField`] (#8350).
#[inline]
pub fn member_delimiters_ok<F: DocumentFields>(
    key: &F::Value,
    key_cursor: &F::Cursor,
    value: Option<&F::Value>,
    value_cursor: &F::Cursor,
    is_first: bool,
) -> bool {
    key_delimiter_ok::<F>(key, key_cursor, is_first) && value_delimiter_ok::<F>(value, value_cursor)
}

/// [`DocumentField::checked_key`] for a walk holding cursors
/// ([`DocumentFields::uncons_cursors`]) rather than a [`DocumentField`] (#8350).
#[inline]
#[allow(clippy::too_many_arguments)] // STYLE-0004: mirrors `DocumentField::checked_key` unpacked onto cursors so callers avoid building the 152-byte `DocumentField` (#8350)
pub fn checked_cursors_key<S: EvalSemantics, F, M: KeyedMap + ?Sized>(
    key: &F::Value,
    key_cursor: &F::Cursor,
    value: Option<&F::Value>,
    value_cursor: &F::Cursor,
    fields: &F,
    map: &M,
    guard: &mut DisplayKeyGuard,
    is_first: bool,
) -> Result<String, EvalError>
where
    F: DocumentFields,
{
    let resolved = checked_member_key::<S, F, M>(key, fields, map, guard)?;
    if !member_delimiters_ok::<F>(key, key_cursor, value, value_cursor, is_first) {
        return Err(fields.malformed_member_error());
    }
    Ok(resolved)
}

/// [`checked_cursors_key`] returning a [`super::value::SharableString`] so short unescaped keys
/// stay inline without heap allocation.
#[inline]
#[allow(clippy::too_many_arguments)] // STYLE-0004: mirrors `checked_cursors_key`
pub fn checked_cursors_key_shared<S: EvalSemantics, F, M: KeyedMap + ?Sized>(
    key: &F::Value,
    key_cursor: &F::Cursor,
    value: Option<&F::Value>,
    value_cursor: &F::Cursor,
    fields: &F,
    map: &M,
    guard: &mut DisplayKeyGuard,
    is_first: bool,
) -> Result<super::value::SharableString, EvalError>
where
    F: DocumentFields,
{
    let resolved = resolve_display_key_shared::<S, _, _>(key, map, guard)?
        .ok_or_else(|| fields.malformed_member_error())?;
    if !member_delimiters_ok::<F>(key, key_cursor, value, value_cursor, is_first) {
        return Err(fields.malformed_member_error());
    }
    Ok(resolved)
}

/// [`DocumentField::checked_key_lazy`] for a walk holding cursors
/// ([`DocumentFields::uncons_cursors`]) rather than a [`DocumentField`] (#8350).
#[inline]
#[allow(clippy::too_many_arguments)] // STYLE-0004: mirrors `DocumentField::checked_key_lazy` unpacked onto cursors so callers avoid building the 152-byte `DocumentField` (#8350)
pub fn checked_cursors_key_lazy<S: EvalSemantics, F>(
    key: &F::Value,
    key_cursor: &F::Cursor,
    value: Option<&F::Value>,
    value_cursor: &F::Cursor,
    fields: &F,
    first: impl FnOnce() -> Option<F>,
    consumed: usize,
    ledger: &mut LazyKeyLedger,
) -> Result<(), EvalError>
where
    F: DocumentFields,
{
    ledger.admit::<S, F>(key, first, consumed, fields)?;
    if !member_delimiters_ok::<F>(key, key_cursor, value, value_cursor, consumed == 0) {
        return Err(fields.malformed_member_error());
    }
    Ok(())
}

/// The key half of [`DocumentField::checked_key`], with no delimiter check.
///
/// A member's display key under the #1642 collision rules (or raising on a decode failure when
/// `S::RAISE_ON_UNDECODABLE_KEY`, #8511), or the malformed-member error for a key that will not
/// stringify at all (#1194). One definition for `checked_key` and for the walks that read a
/// member's parts ([`DocumentFields::try_for_each_member`]) because their format checks no
/// delimiters (#2664).
pub fn checked_member_key<S: EvalSemantics, F, M: KeyedMap + ?Sized>(
    key: &F::Value,
    fields: &F,
    map: &M,
    guard: &mut DisplayKeyGuard,
) -> Result<String, EvalError>
where
    F: DocumentFields,
{
    resolve_display_key::<S, _, _>(key, map, guard)?.ok_or_else(|| fields.malformed_member_error())
}

/// [`checked_member_key`] returning a [`super::value::SharableString`] so short keys (`<= 23`
/// bytes) stay inline without heap allocation.
#[inline]
pub fn checked_member_key_shared<S: EvalSemantics, F, M: KeyedMap + ?Sized>(
    key: &F::Value,
    fields: &F,
    map: &M,
    guard: &mut DisplayKeyGuard,
) -> Result<super::value::SharableString, EvalError>
where
    F: DocumentFields,
{
    resolve_display_key_shared::<S, _, _>(key, map, guard)?
        .ok_or_else(|| fields.malformed_member_error())
}

/// The #1642 key-collision bookkeeping of an object walk that keeps none of
/// its members, built lazily (#3478; the same idea as #2061's
/// `push_generic_document_validation_error`).
///
/// [`DisplayKeyGuard::check`] reports a collision only when the key is
/// already present *and* a decode-failure fallback spelling is involved --
/// this key's, or one it recorded earlier. So until the first fallback key,
/// no collision is possible whatever the map holds, and the map's only effect
/// is one `String` and one hash per key. A well-formed object therefore never
/// builds it. When a fallback key does appear at position `k`, a later
/// fallback can collide with an earlier *clean* key, so the first `k` keys
/// are re-walked into the map then, and every key from there on is checked
/// and recorded exactly as `resolve_display_key` would. The error order is
/// the eager walk's: a collision is reported at the member that causes it,
/// ahead of anything after it.
#[derive(Default)]
pub struct LazyKeyLedger {
    map: IndexMap<String, ()>,
    guard: DisplayKeyGuard,
    seeded: bool,
}

impl LazyKeyLedger {
    /// Check `key`, the `consumed`-th member of the object whose members
    /// start at `first`, against the members before it.
    ///
    /// `display_key_kind`, not `key_display_string_kind`: the object this
    /// mirrors is `to_owned_cursor`'s, whose map build also flags a YAML
    /// complex key as a fallback (#2519).
    fn admit<S: EvalSemantics, F: DocumentFields>(
        &mut self,
        key: &F::Value,
        first: impl FnOnce() -> Option<F>,
        consumed: usize,
        fields: &F,
    ) -> Result<(), EvalError> {
        let (key, is_fallback) = if S::RAISE_ON_UNDECODABLE_KEY {
            match key.display_key_kind_checked() {
                Ok(Some(pair)) => pair,
                Ok(None) => return Err(fields.malformed_member_error()),
                Err(reason) => return Err(EvalError::decode_failure(reason)),
            }
        } else {
            let Some(pair) = key.display_key_kind() else {
                return Err(fields.malformed_member_error());
            };
            pair
        };
        if !self.seeded {
            if !is_fallback {
                return Ok(());
            }
            self.seeded = true;
            let mut earlier = first();
            let mut replayed = 0usize;
            // The list holds this member and whatever follows it, so it never
            // runs out before `consumed` members have been replayed.
            while let Some((key_cursor, _, rest)) = earlier.as_ref().and_then(F::uncons_cursors) {
                if replayed == consumed {
                    break;
                }
                // Every earlier key was clean (else this would have seeded
                // then), so none needs the guard.
                let key = key_cursor.value();
                if let Some((clean, _)) = key.display_key_kind() {
                    self.map.insert(clean.into_owned(), ());
                }
                earlier = Some(rest);
                replayed += 1;
            }
        }
        if !self.guard.check(&self.map, &key, is_fallback) {
            return Err(EvalError::colliding_display_key(&key));
        }
        self.map.insert(key.into_owned(), ());
        Ok(())
    }
}

/// Iterator-like access to array elements.
pub trait DocumentElements: Sized + Copy + Clone {
    /// The value type for elements.
    type Value: DocumentValue;

    /// The cursor type.
    type Cursor: DocumentCursor<Value = Self::Value>;

    /// Get the first element and remaining elements.
    fn uncons(&self) -> Option<(Self::Value, Self)>;

    /// Get the first element's cursor and remaining elements.
    fn uncons_cursor(&self) -> Option<(Self::Cursor, Self)>;

    /// The comment written after the `-` of the first element when its value starts on a
    /// later line (`- # note` / `  k: v`), `#` and all, or `None` (#4231).
    ///
    /// [`uncons_cursor`](Self::uncons_cursor) resolves such a bare `-` to its value, and
    /// the comment lives on the `-` wrapper that resolution steps past, so a consumer that
    /// rebuilds the presentation from the cursor (the DOM write route) cannot see it
    /// otherwise. JSON has no such comment, hence the default.
    fn first_dash_comment(&self) -> Option<String> {
        None
    }

    /// Get element by index (0-based).
    fn get(&self, index: usize) -> Option<Self::Value>;

    /// Get element by index (0-based) and return a cursor to it.
    ///
    /// Default: walks [`uncons_cursor`](Self::uncons_cursor) `index` times —
    /// the same sibling-walk `get` itself performs for both YAML and JSON
    /// today, so this costs no more than `get`.
    fn get_cursor(&self, index: usize) -> Option<Self::Cursor> {
        let mut elems = *self;
        for _ in 0..index {
            let (_, rest) = elems.uncons_cursor()?;
            elems = rest;
        }
        elems.uncons_cursor().map(|(cursor, _)| cursor)
    }

    /// Check if there are no elements.
    fn is_empty(&self) -> bool;

    /// Whether every remaining element has a semi-index structural tag of object or `null`,
    /// checked without decoding element contents (#8650). Conservative default `false`.
    fn all_elements_object_or_null(&self) -> bool {
        false
    }

    /// A cheap identity of this list: the node id of the element it stands at
    /// and the document's token, read without resolving the element or
    /// finding its next sibling (which [`uncons_cursor`](Self::uncons_cursor)
    /// does). Two lists with the same identity are the same list, because the
    /// rest of an array is determined by where it starts (#4035). `None` for
    /// an exhausted list or a format that does not support the element index.
    ///
    /// The id need not be the node `uncons_cursor` hands back (a YAML list may
    /// stand at a `-` wrapper that `uncons_cursor` resolves past); it need
    /// only be the same every time for the same list.
    fn head_id(&self) -> Option<(usize, usize)> {
        None
    }

    /// The list of this list's document that stands at the node `id`, where
    /// `id` is a [`head_id`](Self::head_id) some list of the same array
    /// reported: the same list, rebuilt, so walking it with
    /// [`uncons_cursor`](Self::uncons_cursor) yields what walking the original
    /// did (#4162). `None` when `self` is exhausted, `id` names no node, or the
    /// format does not support the element index.
    fn at_head_id(&self, _id: usize) -> Option<Self> {
        None
    }

    /// Count the number of elements.
    fn len(&self) -> usize {
        let mut count = 0;
        let mut elems = *self;
        while let Some((_, rest)) = elems.uncons() {
            count += 1;
            elems = rest;
        }
        count
    }

    /// Collect all elements into a Vec.
    fn collect_values(&self) -> Vec<Self::Value> {
        let mut values = Vec::new();
        let mut elems = *self;
        while let Some((value, rest)) = elems.uncons() {
            values.push(value);
            elems = rest;
        }
        values
    }

    /// Collect a cursor for every element into a Vec.
    fn collect_cursors(&self) -> Vec<Self::Cursor> {
        let mut cursors = Vec::new();
        let mut elems = *self;
        while let Some((cursor, rest)) = elems.uncons_cursor() {
            cursors.push(cursor);
            elems = rest;
        }
        cursors
    }

    /// The error to raise for an element preceded by a malformed `,`
    /// (#1677) -- the array counterpart of
    /// [`DocumentFields::malformed_member_error`], which this trait had no
    /// equivalent of before #1677 (an array element can only be malformed
    /// in its own content, never by pairing, until the delimiter class).
    ///
    /// The default is unreachable for every format shipped today, same
    /// reasoning as that method's own default.
    fn malformed_element_error(&self) -> EvalError {
        // #2286: decode_failure, not new -- see malformed_delimiter_error's
        // identical reasoning above.
        EvalError::decode_failure("Invalid document text: malformed array element")
    }

    /// [`collect_cursors`](Self::collect_cursors), refusing an element
    /// preceded by a malformed `,` (#1677).
    ///
    /// A separate method rather than a change to `collect_cursors` itself:
    /// several callers (`shuffle`, `pivot`) reach each element through
    /// `to_owned_cursor` regardless, which already validates *that*
    /// element's own contents, so paying for a fresh `text_position()` per
    /// element here would tax them for a check their own walk makes moot.
    /// Only a caller that needs the gap between siblings checked --
    /// `.[]`/`to_entries` on arrays -- uses this instead.
    fn collect_cursors_checked(&self) -> Result<Vec<Self::Cursor>, EvalError> {
        // #2334: the walk lives in a closure purely so its two error returns
        // funnel through one `Result` this method can assert on -- see
        // `debug_assert_materialization_error`. A second (provided) trait
        // method would have done the same job at the cost of widening
        // `DocumentElements`'s surface for an assert; nothing else about the
        // walk changed.
        let walk = || -> Result<Vec<Self::Cursor>, EvalError> {
            let mut cursors = Vec::new();
            let mut elems = *self;
            let mut is_first = true;
            while let Some((cursor, rest)) = elems.uncons_cursor() {
                if !cursor.element_gap_ok(is_first) {
                    return Err(self.malformed_element_error());
                }
                cursors.push(cursor);
                elems = rest;
                is_first = false;
            }
            // #2261: trailing stray comma after a real last element (`[1,]`) --
            // free here since this walk already resolved every element's own
            // cursor; mirrors `to_owned_cursor_at_depth`'s own `last_elem` check
            // (#2243) rather than duplicating its logic. `collect_cursors_checked`
            // has no container cursor to check the *zero-element* stray-comma
            // shape (`[,]`, #2211) against -- same documented limitation as
            // `to_owned_at_depth`'s own value-only callers.
            if let Some(last) = cursors.last() {
                if !trailing_element_gap_ok(last, b']') {
                    return Err(self.malformed_element_error());
                }
            }
            Ok(cursors)
        };
        let result = walk();
        debug_assert_materialization_error(&result);
        result
    }

    /// [`DocumentElements::len`], refusing a trailing stray `,` after a real
    /// last element (`[1,]`, #2261) as it walks -- the array counterpart of
    /// [`effective_len_checked`]'s object case.
    ///
    /// Walks with `uncons_cursor` rather than `len`'s own `uncons`: the
    /// check needs each element's own position, which only the cursor
    /// carries (`len`'s plain `Value` does not). Keeps no `Vec` unlike
    /// [`collect_cursors_checked`](Self::collect_cursors_checked) -- `length`
    /// only ever wanted the count, and collecting one would be a pure
    /// O(n)-space cost for an O(1)-space answer, the same reasoning
    /// `Builtin::Last`'s own inline walk already applies (#1629).
    fn len_checked(&self) -> Result<usize, EvalError> {
        let mut count = 0usize;
        let mut elems = *self;
        let mut is_first = true;
        let mut last: Option<Self::Cursor> = None;
        while let Some((cursor, rest)) = elems.uncons_cursor() {
            if !cursor.element_gap_ok(is_first) {
                return Err(self.malformed_element_error());
            }
            count += 1;
            last = Some(cursor);
            elems = rest;
            is_first = false;
        }
        if let Some(last) = last {
            if !trailing_element_gap_ok(&last, b']') {
                return Err(self.malformed_element_error());
            }
        }
        Ok(count)
    }
}

#[cfg(test)]
mod key_hash_tests {
    use super::{key_hash, key_span_fingerprint, KeyHashes, PAIRWISE_SPAN_SCAN_LIMIT};

    /// The one property both pairwise duplicate-key scans rely on, now
    /// that [`key_span_fingerprint`] is one definition shared between
    /// them rather than two hand-synchronised copies (#2608 review):
    /// **distinct fingerprints prove distinct spans**. Only that
    /// direction -- a collision is allowed, and each caller resolves one
    /// by comparing the spans themselves.
    ///
    /// Swept over every pair drawn from a list that deliberately includes
    /// the two degenerate spans (the empty key and a one-byte key, whose
    /// missing content bytes read as `0`), spans equal in length but not
    /// in content, spans equal in their first and last content bytes but
    /// not in the middle, escaped and raw spellings of one key, and
    /// non-ASCII content.
    #[test]
    fn key_span_fingerprint_separates_only_distinct_spans_2608() {
        const SPANS: &[&[u8]] = &[
            br#""""#,
            br#""a""#,
            br#""b""#,
            br#""ab""#,
            br#""ba""#,
            br#""axb""#,
            br#""ayb""#,
            br#""a\/b""#,
            br#""a/b""#,
            "\"é\"".as_bytes(),
            "\"日本\"".as_bytes(),
        ];
        for (i, left) in SPANS.iter().enumerate() {
            for right in &SPANS[i..] {
                if key_span_fingerprint(left) != key_span_fingerprint(right) {
                    assert_ne!(left, right, "distinct fingerprints mean distinct spans");
                }
            }
        }
        // A middle-byte-only difference is the collision this scheme
        // accepts by design -- same length, same first and last content
        // byte. The callers' own byte comparison settles it, so pin that
        // the fingerprint alone does not.
        assert_eq!(
            key_span_fingerprint(br#""axb""#),
            key_span_fingerprint(br#""ayb""#),
            "same length, same first and last content byte"
        );
        // Both pairwise scans size a fixed-length array from this
        // constant and index it by key position, so the tier has to be
        // wide enough to hold every span the sweep above compares.
        assert!(SPANS.len() <= PAIRWISE_SPAN_SCAN_LIMIT);
    }

    /// The set answers "already seen" exactly for repeated hashes, and
    /// `len` counts distinct ones — the two properties `census` derives
    /// its whole answer from.
    #[test]
    fn key_hashes_reports_repeats_and_counts_distinct_1514() {
        let mut seen = KeyHashes::with_capacity(4);
        assert!(!seen.insert(key_hash(b"a")));
        assert!(!seen.insert(key_hash(b"b")));
        assert!(seen.insert(key_hash(b"a")), "second `a` is a repeat");
        assert!(!seen.insert(key_hash(b"c")));
        assert_eq!(seen.len(), 3);
    }

    /// A table built with no capacity hint must grow correctly, because
    /// the streaming callers cannot count their keys up front. Growing
    /// rehashes from the stored hashes, so nothing may be lost or
    /// duplicated across the resize.
    #[test]
    fn key_hashes_grows_without_losing_entries_1514() {
        const N: usize = 5_000;
        let mut seen = KeyHashes::default();
        assert!(seen.is_empty());
        for i in 0..N {
            let key = alloc::format!("k{i}");
            assert!(
                !seen.insert(key_hash(key.as_bytes())),
                "{key} is the first of its kind"
            );
        }
        assert_eq!(seen.len(), N, "every distinct key survived the growth");
        for i in 0..N {
            let key = alloc::format!("k{i}");
            assert!(seen.insert(key_hash(key.as_bytes())), "{key} repeats");
        }
        assert_eq!(seen.len(), N, "a repeat adds nothing");
    }

    /// Zero is the empty-slot marker, so a key hashing to zero has to be
    /// folded onto another value rather than read back as "empty" — which
    /// would let it repeat forever undetected.
    #[test]
    fn key_hashes_handles_a_zero_hash_1514() {
        let mut seen = KeyHashes::with_capacity(2);
        assert!(!seen.insert(0));
        assert!(seen.insert(0), "a zero hash must still register as seen");
        assert_eq!(seen.len(), 1);
    }

    /// The hash must depend on length as well as content, or `"ab"` and
    /// `"ab\0"` would collide constantly through the tail path and turn
    /// every wide object into an exact-resolution pass.
    #[test]
    fn key_hash_separates_length_from_content_1514() {
        assert_ne!(key_hash(b"ab"), key_hash(b"ab\0"));
        assert_ne!(key_hash(b""), key_hash(b"\0"));
        assert_eq!(key_hash(b"abcdefghij"), key_hash(b"abcdefghij"));
    }

    /// splitmix64 over a counter: 786,432 distinct hashes for the ceiling
    /// test below without allocating a `String` per key, which in an
    /// unoptimized test build dominates everything else.
    fn mix(i: u64) -> u64 {
        let mut z = i.wrapping_mul(0x9E37_79B9_7F4A_7C15);
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// The seed and the walk must agree about the zero fold (#1588).
    ///
    /// [`KeyHashes::into_hashes`] hands back what `insert` stored -- folded --
    /// and `object_keys_repeat` extends that same list with hashes it folds
    /// itself. If either side skipped the fold, a key hashing to zero would
    /// be `1` on one side and `0` on the other, and a genuine duplicate
    /// spanning the ceiling would be missed: wrong output, not a slow path.
    /// Driven directly because no reachable key is known to hash to zero, so
    /// no document-level test can produce this.
    #[test]
    fn key_hashes_fold_agrees_across_the_seam_1588() {
        assert_eq!(KeyHashes::fold_hash(0), 1, "zero is the empty-slot marker");
        assert_eq!(KeyHashes::fold_hash(1), 1, "and folds onto one");
        assert_eq!(KeyHashes::fold_hash(7), 7, "everything else is itself");

        // What the table stored for a zero hash is what the walk would
        // produce for the same key -- the property the seam depends on.
        let mut seen = KeyHashes::new();
        assert!(!seen.insert(0));
        assert_eq!(seen.into_hashes(), alloc::vec![KeyHashes::fold_hash(0)]);
    }

    /// [`KeyHashes::has_repeat`] is the batch form of a loop of `insert`s
    /// (#3333) and must give the same verdict on every list -- a repeat at
    /// the first, middle and last position, adjacent and far apart, the
    /// zero hash that folds onto `1`, and lists of every length through the
    /// table's rounding points.
    #[test]
    fn key_hashes_has_repeat_agrees_with_insert_3333() {
        fn by_insert(hashes: &[u64]) -> bool {
            let mut seen = KeyHashes::new();
            hashes.iter().any(|&hash| seen.insert(hash))
        }
        fn mix(i: u64) -> u64 {
            let mut x = i.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            x ^= x >> 29;
            x.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ (x >> 32)
        }

        // Two distinct keys sharing a 64-bit hash are the same hash here:
        // the verdict is "may repeat", which the gate treats as a decline.
        // The list holds hashes only, so there is nothing to disambiguate
        // with.
        assert!(!KeyHashes::has_repeat(&[]));
        assert!(!KeyHashes::has_repeat(&[7]));
        assert!(KeyHashes::has_repeat(&[7, 7]));
        assert!(
            KeyHashes::has_repeat(&[0, 1]),
            "zero folds onto one, as `insert` folds it"
        );
        assert!(KeyHashes::has_repeat(&[0, 0]));
        assert!(!KeyHashes::has_repeat(&[0, 2]));

        // Lengths around every power-of-two table size `with_capacity`
        // rounds to: 4n/3 crosses a power of two at 12, 24, 48, ...
        for n in [
            1usize, 11, 12, 13, 16, 17, 23, 24, 25, 47, 48, 49, 100, 1000, 1536, 1537, 5000,
        ] {
            let distinct: Vec<u64> = (0..n as u64).map(mix).collect();
            assert!(!KeyHashes::has_repeat(&distinct), "{n} distinct hashes");
            assert_eq!(by_insert(&distinct), KeyHashes::has_repeat(&distinct));
            // A repeat of the first hash at each position, plus the
            // neighbours of the last.
            for at in [1, n / 2, n - 1].into_iter().filter(|&at| at > 0 && at < n) {
                let mut repeated = distinct.clone();
                repeated[at] = repeated[0];
                assert!(KeyHashes::has_repeat(&repeated), "{n}: repeat at {at}");
                assert_eq!(by_insert(&repeated), KeyHashes::has_repeat(&repeated));
            }
            // A repeat between the two *last* entries.
            if n >= 2 {
                let mut tail = distinct.clone();
                tail[n - 1] = tail[n - 2];
                assert!(KeyHashes::has_repeat(&tail), "{n}: repeat at the tail");
            }
        }
    }

    /// The batch form stops where the growing table does (#3333):
    /// `SATURATING_KEYS` is the count at which `saturated()` first answers
    /// `true`, one fewer distinct hash settles in a table within the
    /// ceiling, a repeat in the very last slot of that widest list is
    /// found, and a list at the ceiling answers conservatively instead of
    /// building a wider table.
    #[test]
    fn key_hashes_has_repeat_stops_at_the_saturating_width_3333() {
        fn mix(i: u64) -> u64 {
            let mut x = i.wrapping_add(1).wrapping_mul(0x9e37_79b9_7f4a_7c15);
            x ^= x >> 29;
            x.wrapping_mul(0xbf58_476d_1ce4_e5b9) ^ (x >> 32)
        }

        let mut seen = KeyHashes::new();
        for i in 0..KeyHashes::SATURATING_KEYS as u64 - 1 {
            assert!(!seen.insert(mix(i)));
        }
        assert!(!seen.saturated(), "one key short of the width");
        assert!(!seen.insert(mix(u64::MAX)));
        assert!(
            seen.saturated(),
            "SATURATING_KEYS is where saturated() turns true"
        );

        let mut widest: Vec<u64> = (0..KeyHashes::SATURATING_KEYS as u64 - 1)
            .map(mix)
            .collect();
        assert!(
            !KeyHashes::has_repeat(&widest),
            "the widest list that settles"
        );
        let last = widest.len() - 1;
        widest[last] = widest[0];
        assert!(
            KeyHashes::has_repeat(&widest),
            "a repeat in the very last slot"
        );

        let over: Vec<u64> = (0..KeyHashes::SATURATING_KEYS as u64).map(mix).collect();
        assert!(
            KeyHashes::has_repeat(&over),
            "at the ceiling the answer is conservative"
        );
    }

    /// The table stops doubling at [`KeyHashes::MAX_SLOTS`] and says so
    /// (#1588), so a streaming caller can settle a wide object another way
    /// instead of paying 24-38 bytes per key for one that keeps growing.
    ///
    /// Pins *where* saturation arrives, not merely that it does: one slot
    /// early and the ceiling would bite objects `scripts/perf-guard.py`
    /// measures on the pure streaming path; one late and `insert` would
    /// already have degraded to its conservative answer before anyone
    /// asked.
    #[test]
    fn key_hashes_stops_growing_at_the_ceiling_1588() {
        let mut seen = KeyHashes::new();
        let mut inserted = 0usize;
        while !seen.saturated() {
            inserted += 1;
            assert!(
                !seen.insert(mix(inserted as u64)),
                "hash {inserted} is the first of its kind"
            );
            assert!(
                seen.slots.len() <= KeyHashes::MAX_SLOTS,
                "the table grew past its ceiling at {inserted} keys"
            );
        }
        assert_eq!(seen.slots.len(), KeyHashes::MAX_SLOTS);
        assert_eq!(
            inserted,
            KeyHashes::MAX_SLOTS * 3 / 4,
            "saturation lands exactly where `insert` would next have doubled"
        );
        assert_eq!(seen.len(), inserted);

        // Past saturation the table answers conservatively instead of
        // inserting. That keeps the probe loop from ever running out of free
        // slots for a caller that ignores `saturated()`, and it is sound
        // because the type reports a *possible* repeat that every caller
        // resolves against the keys themselves.
        for i in 1..=1_000u64 {
            assert!(
                seen.insert(mix(u64::MAX - i)),
                "a saturated table is conservative"
            );
        }
        assert_eq!(seen.len(), inserted, "and records nothing further");
        assert_eq!(seen.slots.len(), KeyHashes::MAX_SLOTS, "nor allocates");
    }

    /// Low bits carry the index, so a run of keys differing only in their
    /// last byte must not pile into one probe chain. Without the
    /// splitmix64 finalizer this distribution collapses.
    #[test]
    fn key_hash_spreads_the_low_bits_1514() {
        let mut buckets = [0usize; 16];
        for i in 0..4096u32 {
            let key = alloc::format!("field_{i:06}");
            buckets[(key_hash(key.as_bytes()) & 15) as usize] += 1;
        }
        let (lo, hi) = (
            *buckets.iter().min().expect("16 buckets"),
            *buckets.iter().max().expect("16 buckets"),
        );
        // Perfectly uniform is 256 per bucket; allow a wide margin so this
        // pins "not degenerate", not the exact hash function.
        assert!(lo > 150 && hi < 400, "buckets {buckets:?}");
    }
}

#[cfg(test)]
mod object_keys_repeat_tests {
    use super::{
        census, object_keys_repeat, trailing_element_gap_ok, DocumentCursor, DocumentFields,
        DocumentValue,
    };
    use crate::json::light::StandardJson;
    use crate::json::JsonIndex;

    /// [`object_keys_repeat`] is the batch escape hatch a saturated
    /// [`KeyHashes`](super::KeyHashes) hands its whole object to (#1588),
    /// and its verdict decides between retiring the probe outright and
    /// running `collapse_confirmed_repeat`. So it has to agree with
    /// [`census`], the other whole-object walk here, on every shape --
    /// including a repeat that falls *after* the point a streaming probe
    /// would have stopped, which is the case the saturation arm exists for.
    ///
    /// Driven here rather than only through a cap-crossing document because
    /// tripping the real ceiling costs 786,432 keys: the semantics get
    /// covered cheaply at this size, leaving the expensive integration test
    /// to prove only that the arm is wired up.
    #[test]
    fn agrees_with_the_census_1588() {
        for (json, repeated) in [
            (&b"{}"[..], false),
            (br#"{"a":1}"#, false),
            (br#"{"a":1,"b":2}"#, false),
            (br#"{"a":1,"b":2,"a":3}"#, true),
            (br#"{"a":1,"a":2,"b":3}"#, true),
            (br#"{"a":1,"b":2,"c":3,"b":4}"#, true),
            // A key that does not stringify is skipped by both walks, so
            // neither reports a repeat it cannot name.
            (br#"{"a\q":1,"b":2}"#, false),
        ] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let fields = cursor.value().as_object().expect("an object");
            let document = String::from_utf8_lossy(json);
            // An empty seed and the object's own first key pending: the
            // shape `DistinctKeyCursors` hands over, with nothing yet walked.
            let (first, _cursor, rest) = match fields.clone().uncons_key() {
                Some(split) => split,
                None => {
                    assert!(!repeated, "an empty object cannot repeat: {document}");
                    assert!(!census(&fields).repeated, "census on {document}");
                    continue;
                }
            };
            assert_eq!(
                object_keys_repeat(Vec::new(), &first, &rest),
                repeated,
                "{document}"
            );
            assert_eq!(census(&fields).repeated, repeated, "census on {document}");
        }
    }

    /// #5519: JSON converts an object member by member; YAML does not, so a fold over a YAML
    /// document (reached through `succinctly jq`) keeps the whole conversion.
    /// #6922: JSON has no comments, so the props encoder's comment walk never runs over it, and
    /// these defaults answer as for a document without any.
    #[test]
    fn json_has_no_props_comments_6922() {
        let json = br#"{"a": [1]}"#;
        let index = JsonIndex::build(json);
        let root = index.root(json);
        assert!(!root.document_has_comments());
        assert_eq!(root.props_leading_content(), None);
        assert_eq!(root.head_comment_yq_raw(), Vec::<String>::new());
    }

    #[test]
    fn json_projects_object_members_5519() {
        use crate::yaml::YamlIndex;
        fn projects<C: DocumentCursor>(_: &C) -> bool {
            C::PROJECTS_MEMBERS
        }
        let json = br"[1]";
        let index = JsonIndex::build(json);
        assert!(
            projects(&index.root(json)),
            "JSON converts member by member"
        );
        let yaml = b"- 1\n";
        let index = YamlIndex::build(yaml).expect("builds");
        assert!(
            !projects(&index.root(yaml)),
            "YAML keeps the whole conversion"
        );
    }

    /// #2640: JSON is the format the delimiter checks exist for, so it must
    /// keep running them. The flag stays at its `true` default, and every
    /// helper that now consults it still refuses what it refused before: a
    /// doubled `,` before an element or a key, and a stray `,` after the last
    /// child.
    #[test]
    fn json_keeps_its_delimiter_checks_2640() {
        fn has_checks<C: DocumentCursor>(_: &C) -> bool {
            C::HAS_DELIMITER_CHECKS
        }
        let json = br"[1,,2]";
        let index = JsonIndex::build(json);
        let root = index.root(json);
        assert!(has_checks(&root), "JSON declares delimiter checks");
        let mut elems = root.value().as_array().expect("an array");
        let mut verdicts = Vec::new();
        let mut is_first = true;
        while let Some((cursor, rest)) = elems.uncons_cursor() {
            verdicts.push(cursor.element_gap_ok(is_first));
            elems = rest;
            is_first = false;
        }
        assert_eq!(
            verdicts,
            [true, false],
            "`[1,,2]`: the second gap is doubled"
        );

        let json = br"[1,]";
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let (only, _) = root
            .value()
            .as_array()
            .expect("an array")
            .uncons_cursor()
            .expect("one element");
        assert!(
            !trailing_element_gap_ok(&only, b']'),
            "`[1,]`: a stray comma after the last element"
        );

        let json = br#"{"a":1,,"b":2}"#;
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let fields = root.value().as_object().expect("an object");
        let (_, _, rest) = fields.uncons_key().expect("a first field");
        let (second, _) = DocumentFields::uncons(&rest).expect("a second field");
        assert!(
            !second.delimiters_ok::<<StandardJson<'_, Vec<u64>> as DocumentValue>::Fields>(false),
            "`{{\"a\":1,,\"b\":2}}`: the second key's gap is doubled"
        );
    }
}

#[cfg(test)]
mod raw_key_hash_tests {
    use super::{ascii_key_hash, key_hash};

    /// The raw-span shortcut must agree with the decoded path exactly, or
    /// two spellings of one key would land in different buckets and the
    /// probe would miss a real duplicate.
    #[test]
    fn ascii_key_hash_agrees_with_key_hash_1514() {
        for key in [
            &b""[..],
            b"a",
            b"key",
            b"exactly8",
            b"nine_char",
            b"a rather longer key than one word",
            b"k1234567",
        ] {
            assert_eq!(
                ascii_key_hash(key),
                Some(key_hash(key)),
                "{:?}",
                core::str::from_utf8(key)
            );
        }
    }

    /// A non-ASCII span declines the shortcut, so the caller falls back to
    /// the decoded key. Without this the keyed/unkeyed split `census`
    /// counts on could shift on input a validating parser would reject.
    #[test]
    fn ascii_key_hash_declines_non_ascii_1514() {
        assert_eq!(ascii_key_hash("café".as_bytes()), None);
        assert_eq!(ascii_key_hash("日本".as_bytes()), None);
        assert_eq!(ascii_key_hash(&[b'a', 0x80, b'b']), None);
        // The high byte in the *tail* word, past the 8-byte stride, is the
        // case a chunk-only check would miss.
        assert_eq!(ascii_key_hash("aaaaaaaaé".as_bytes()), None);
    }
}

#[cfg(test)]
mod key_hash_and_end_tests {
    use super::{key_hash_and_end_of, key_hash_of, DocumentFields, DocumentValue};
    use crate::json::JsonIndex;

    /// `key_hash_and_end_of` is `key_hash_of` plus `text_end` from one scan
    /// (#3343), so it must answer exactly what the two calls do -- for the
    /// escape-free ASCII key it shortcuts and for every shape it must hand
    /// back to the two-call path: an escape, non-ASCII bytes, a raw DEL, an
    /// unterminated span, a non-string key.
    #[test]
    fn matches_the_two_separate_calls_3343() {
        let documents: &[&[u8]] = &[
            br#"{"k":1}"#,
            br#"{"":1}"#,
            br#"{"a":1}"#,
            br#"{"exactly8":1}"#,
            br#"{"a rather longer key than one word":1}"#,
            br#"{"a\"b":1}"#,
            br#"{"a\u0041":1}"#,
            br#"{"a\\":1}"#,
            "{\"caf\u{e9}\":1}".as_bytes(),
            b"{\"a\x7fb\":1}",
            br#"{"k""#,
            br#"{"k"#,
            br#"{""#,
            br"{",
            br"{12:1}",
            br"{null:1}",
            br#"{ "spaced" : 1 }"#,
        ];
        let mut compared = 0;
        for json in documents {
            let index = JsonIndex::build(json);
            let root = index.root(json);
            let Some(fields) = root.value().as_object() else {
                continue;
            };
            let Some((key, _cursor, _rest)) = fields.uncons_key() else {
                continue;
            };
            compared += 1;
            assert_eq!(
                key_hash_and_end_of(&key),
                (key_hash_of(&key), key.text_end()),
                "{}",
                String::from_utf8_lossy(json)
            );
            if let Some((raw, end)) = key.key_raw_unescaped_with_end() {
                assert_eq!(Some(raw), key.key_raw_unescaped());
                assert_eq!(Some(end), key.text_end());
            }
        }
        // A shape that yields no key is skipped above; this keeps the loop
        // from passing with nothing compared.
        assert!(compared >= 10, "only {compared} documents yielded a key");
    }

    /// The shortcut must actually fire on the shape it exists for, or the
    /// test above could pass with the second scan never removed.
    #[test]
    fn escape_free_ascii_key_takes_the_single_scan_3343() {
        let json = br#"{"k12345":1}"#;
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let fields = root.value().as_object().expect("an object");
        let (key, _, _) = fields.uncons_key().expect("a key");
        let (raw, end) = key.key_raw_unescaped_with_end().expect("the single scan");
        assert_eq!(raw, b"k12345");
        assert_eq!(end, 9, "one past the closing quote");
        // An escaped key and an unterminated one both decline it.
        let json = br#"{"a\nb":1}"#;
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let fields = root.value().as_object().expect("an object");
        let (key, _, _) = fields.uncons_key().expect("a key");
        assert!(
            key.key_raw_unescaped_with_end().is_none(),
            "an escape declines the single scan"
        );
    }
}

#[cfg(test)]
mod repeated_hashes_tests {
    use super::{
        any_hash_repeats, hashes_repeat, repeated_hashes, shared_hashes, PREFILTER_MAX,
        PREFILTER_MIN,
    };

    /// The reference the prefilter must equal: sort everything.
    fn by_sorting(hashes: &[u64]) -> (Vec<u64>, usize) {
        let mut sorted = hashes.to_vec();
        sorted.sort_unstable();
        shared_hashes(&sorted)
    }

    /// Both prefiltered answers equal the sort's on `hashes`: the shared list
    /// and distinct count of [`repeated_hashes`], and the yes/no of
    /// [`any_hash_repeats`] (#4169), checked against a full sort and
    /// [`hashes_repeat`] rather than against `repeated_hashes`, so the two
    /// cannot agree on a shared mistake.
    fn assert_matches_the_sort(hashes: &[u64], what: &str) {
        assert_eq!(
            repeated_hashes(hashes.to_vec()),
            by_sorting(hashes),
            "{what}"
        );
        let mut sorted = hashes.to_vec();
        sorted.sort_unstable();
        assert_eq!(
            any_hash_repeats(hashes.to_vec()),
            hashes_repeat(&sorted),
            "any_hash_repeats, {what}"
        );
    }

    /// xorshift64*, so the inputs are the same on every platform.
    fn stream(seed: u64) -> impl Iterator<Item = u64> {
        let mut state = seed | 1;
        core::iter::repeat_with(move || {
            state ^= state >> 12;
            state ^= state << 25;
            state ^= state >> 27;
            state.wrapping_mul(0x2545_f491_4f6c_dd1d)
        })
    }

    /// The prefilter answers what the sort does -- the shared list *and* the
    /// distinct count, which `census` subtracts from -- for inputs with no
    /// repeat, a few, many, and every hash equal.
    #[test]
    fn matches_the_sort_on_every_repeat_shape_3343() {
        for n in [
            0usize,
            1,
            2,
            3,
            63,
            64,
            65,
            PREFILTER_MIN - 1,
            PREFILTER_MIN,
            PREFILTER_MIN + 1,
            1000,
            4096,
            50_000,
        ] {
            let unique: Vec<u64> = stream(n as u64 + 1).take(n).collect();
            let mut cases: Vec<(&str, Vec<u64>)> = vec![("unique", unique.clone())];
            if n >= 4 {
                let mut few = unique.clone();
                few[n - 1] = few[0];
                few[n / 2] = few[1];
                cases.push(("two repeats", few));
                let mut thrice = unique.clone();
                thrice[n - 1] = thrice[0];
                thrice[n - 2] = thrice[0];
                cases.push(("one value three times", thrice));
                let mut half = unique.clone();
                for i in 0..n / 2 {
                    half[n - 1 - i] = half[i];
                }
                cases.push(("every value twice", half));
            }
            cases.push(("all equal", vec![0x9e37_79b9_7f4a_7c15; n]));
            cases.push(("zero", vec![0; n]));
            for (name, hashes) in cases {
                assert_matches_the_sort(&hashes, &format!("{name}, n = {n}"));
            }
        }
    }

    /// Distinct hashes that share every low bit all land on one bitset bit.
    /// None repeats, so the answer is "no repeat" however many fall on it --
    /// the case that sends the whole input through the fallback sort.
    #[test]
    fn distinct_hashes_on_one_bit_are_not_a_repeat_3343() {
        let hashes: Vec<u64> = (0..5000u64).map(|i| (i + 1) << 40).collect();
        let (shared, distinct) = repeated_hashes(hashes.clone());
        assert_eq!(shared, Vec::<u64>::new());
        assert_eq!(distinct, 5000);
        assert!(!any_hash_repeats(hashes.clone()));
        // ...and a real repeat among them is still found.
        let mut with_repeat = hashes;
        with_repeat[4999] = with_repeat[7];
        assert!(any_hash_repeats(with_repeat.clone()));
        assert_matches_the_sort(&with_repeat, "one bit, one repeat");
    }

    /// The ceiling is inclusive: `PREFILTER_MAX` hashes still take the
    /// prefilter, one more takes the plain sort, and both answer what the
    /// sort does -- with a repeat planted so the answer is not just "none".
    #[test]
    fn the_ceiling_is_inclusive_and_both_sides_match_the_sort_3343() {
        for n in [PREFILTER_MAX, PREFILTER_MAX + 1] {
            let mut hashes: Vec<u64> = stream(7).take(n).collect();
            let last = hashes.len() - 1;
            assert!(!any_hash_repeats(hashes.clone()), "unique, n = {n}");
            hashes[last] = hashes[100];
            assert!(any_hash_repeats(hashes.clone()), "n = {n}");
            assert_matches_the_sort(&hashes, &format!("n = {n}"));
        }
    }

    /// Most hashes repeating is the other way the filter stops filtering
    /// (about half land on an already-set bit): it must hand the whole list
    /// to the sort and still count every distinct value once.
    #[test]
    fn a_mostly_repeated_list_gives_up_filtering_and_still_matches_3343() {
        let base: Vec<u64> = stream(11).take(3000).collect();
        let mut hashes = base.clone();
        hashes.extend(base.iter().copied().take(2900));
        assert_matches_the_sort(&hashes, "mostly repeated");
    }
}

#[cfg(test)]
mod checked_len_tests {
    use super::{effective_len_checked, DocumentValue};
    use crate::json::JsonIndex;

    /// The two arms of [`effective_len_checked`] must agree about whether a
    /// document is well formed (#1194).
    ///
    /// `collapse` picks between two entirely separate implementations -- the
    /// `census` walk and `checked_len` -- and only the first is reachable
    /// through a shipped binary today: `collapse` is true in jq mode, and the
    /// no-collapse arm belongs to yq mode, whose parser validates and so can
    /// never present a malformed member. That is exactly why the arms are
    /// driven directly here. An unexercised copy of a predicate is how two
    /// copies drift, and the pairing is the property worth pinning: whichever
    /// arm a future format lands on, it must give the same verdict and the
    /// same count.
    #[test]
    fn both_arms_agree_on_malformed_and_well_formed_objects_1194() {
        for (json, expected) in [
            (&br#"{"a":1,"b":2}"#[..], Some(2)),
            // Collapsing is the one thing the arms legitimately differ on:
            // jq's rule folds the repeat, yq's keeps both.
            (&br#"{"a":1,"a":2}"#[..], None),
            (b"{}", Some(0)),
            (b"{invalid}", None),           // orphan, post-walk check
            (br#"{123: 1, "b": 2}"#, None), // bad key, per-field check
            (br#"{"a":1, "b"}"#, None),     // orphan behind a good field
            // #1677: the delimiter class, same shared walk.
            (br#"{"a" 1,"b":2}"#, None), // missing `:` on the first field
            (br#"{"a":1 "b":2}"#, None), // missing `,` between fields
            (br#"{"a":1,,"b":2}"#, None), // doubled `,` between fields
        ] {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let fields = cursor.value().as_object().expect("an object");

            let collapsed = effective_len_checked(&fields, true);
            let plain = effective_len_checked(&fields, false);

            assert_eq!(
                collapsed.is_ok(),
                plain.is_ok(),
                "the arms disagree about {}: {collapsed:?} vs {plain:?}",
                String::from_utf8_lossy(json)
            );
            if let Some(len) = expected {
                assert_eq!(collapsed.as_ref().ok(), Some(&len));
                assert_eq!(plain.as_ref().ok(), Some(&len));
            }
            if let Err(err) = &plain {
                // Same cause, not merely the same verdict -- `checked_len`
                // asks the offending key's list while the census arm asks
                // the head, and `malformed_member_error` is a method rather
                // than a per-site literal precisely so those coincide.
                assert_eq!(err.message, collapsed.unwrap_err().message);
                assert!(err.message.contains("Invalid JSON text"));
            }
        }
    }

    /// A key that will not *decode* is #1247's fault, not #1194's, on the
    /// no-collapse arm too -- the distinction `key_is_malformed` exists to
    /// make, checked on the copy of it that no shipped binary reaches.
    #[test]
    fn the_plain_arm_leaves_decode_failures_alone_1194() {
        let json: &[u8] = br#"{"a\q":1,"b":2}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");

        assert_eq!(effective_len_checked(&fields, false).ok(), Some(2));
    }
}

#[cfg(test)]
mod key_display_string_tests {
    use super::{
        effective_keys, effective_len_checked, key_display_string, key_is_malformed,
        DocumentFields, DocumentValue,
    };
    use crate::json::JsonIndex;

    /// A normal key stringifies exactly as `key_string()` already would --
    /// the fallback must never engage when there is nothing to fall back
    /// from.
    #[test]
    fn normal_key_is_unaffected_1642() {
        let json: &[u8] = br#"{"a":1}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");
        let (field, _) = fields.uncons().expect("one field");
        assert_eq!(key_display_string(&field.key()).as_deref(), Some("a"));
    }

    /// A key whose bytes won't *decode* (#1247) gets its raw source span
    /// instead of raising -- the whole point of #1642.
    #[test]
    fn decode_failure_key_falls_back_to_raw_span_1642() {
        let json: &[u8] = br#"{"a\q":1}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");
        let (field, _) = fields.uncons().expect("one field");
        assert_eq!(key_display_string(&field.key()).as_deref(), Some("a\\q"));
    }

    /// A key the format's grammar never allowed at all (#1194) is a
    /// different, structural fault -- still `None`, still the caller's cue
    /// to raise.
    #[test]
    fn structurally_malformed_key_still_reports_none_1642() {
        let json: &[u8] = br"{123: 1}";
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");
        let (field, _) = fields.uncons().expect("one field");
        assert!(key_display_string(&field.key()).is_none());
        assert!(key_is_malformed(&field.key()));
    }

    /// Two different decode-failure keys with byte-identical source spans
    /// must never collapse into one under jq mode's collapse rule (#1385) --
    /// `effective_keys` has to decide collapse from `key_hash_of`/
    /// `key_string`, which stay `None`-safe for a decode failure, *before*
    /// `key_display_string`'s fallback is ever applied for display.
    #[test]
    fn effective_keys_never_collapses_colliding_decode_failures_1642() {
        let json: &[u8] = br#"{"\ud800":1,"\ud800":2}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");

        let keys = effective_keys(&fields, true).expect("no genuine #1194 fault");
        assert_eq!(keys, vec!["\\ud800".to_string(), "\\ud800".to_string()]);
    }

    /// A real duplicate still collapses under jq mode exactly as before --
    /// `effective_keys`'s rewrite around `DistinctKeyCursors` must not
    /// regress the ordinary case it replaces.
    #[test]
    fn effective_keys_still_collapses_a_real_duplicate_1642() {
        let json: &[u8] = br#"{"a":1,"a":2,"b":3}"#;
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");

        assert_eq!(
            effective_keys(&fields, true).expect("well formed"),
            vec!["a".to_string(), "b".to_string()]
        );
        assert_eq!(
            effective_keys(&fields, false).expect("well formed"),
            vec!["a".to_string(), "a".to_string(), "b".to_string()]
        );
    }

    /// YAML counterpart of [`effective_keys_never_collapses_colliding_decode_failures_1642`]
    /// -- #1678. Unlike JSON, `YamlValue::key_string()` never returns `None`
    /// at all (#222), so before `key_hash_of` learned to check
    /// `string_decode_error()` first, two different undecodable YAML keys
    /// hashed the same `""` fallback and silently collapsed into one,
    /// violating #1385's "never a duplicate" rule on this format too.
    #[test]
    fn effective_keys_never_collapses_colliding_yaml_decode_failures_1678() {
        use crate::yaml::YamlIndex;

        let yaml = b"\"a\\qb\": 1\n\"a\\zc\": 2\n";
        let index = YamlIndex::build(yaml).expect("valid YAML");
        let cursor = index.root(yaml);
        let mapping_cursor = cursor
            .first_child()
            .expect("YAML document should have content");
        let fields = mapping_cursor.value().as_object().expect("a mapping");

        assert_eq!(effective_len_checked(&fields, true).ok(), Some(2));
        let keys = effective_keys(&fields, true).expect("no genuine #1194 fault");
        assert_eq!(keys, vec![String::new(), String::new()]);
    }

    /// `DocumentFields::keys()`'s per-field raise for a key the format's
    /// grammar never allowed at all (#1194) -- distinct from a
    /// decode-failure key, which `key_display_string` now folds into a
    /// fallback spelling instead (#1642) and which this method no longer
    /// raises on either. This trait method itself has had no production
    /// caller since `effective_keys`'s own #1385 rewrite moved off it (see
    /// that function's doc comment above), but it stays `pub` API surface
    /// and must keep raising correctly for a caller outside this crate.
    #[test]
    fn document_fields_keys_raises_on_malformed_key_1194() {
        let json: &[u8] = br"{123: 1}";
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");
        let err = fields.keys().expect_err("a bare numeric key is not JSON");
        assert!(err.message.contains("Invalid JSON text"), "{err:?}");
    }

    /// The post-walk sibling of the test above: `{invalid}`'s lone child
    /// never pairs into a field at all, so nothing reaches the per-field
    /// check -- only `ends_unpaired()` after the loop catches it, same
    /// two-fault split as `test_jq_malformed_object_keys_raises_on_both_faults_1194`
    /// in `tests/jq_cli_tests.rs` exercises through the CLI.
    #[test]
    fn document_fields_keys_raises_on_unpaired_trailing_field_1194() {
        let json: &[u8] = br"{invalid}";
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");
        let err = fields.keys().expect_err("an unpaired member is not JSON");
        assert!(err.message.contains("Invalid JSON text"), "{err:?}");
    }
}

/// The receiver equivalence [`container_tail_gap_ok`] relies on when it
/// delegates its `Some(last_child)` arm to [`child_tail_gap_ok`].
///
/// That delegation swaps which cursor the error is raised *from*: the
/// container's, as the cursor-domain call sites originally wrote it, for the
/// last child's. It is sound only because `JsonCursor::malformed_delimiter_error`
/// reports `self.text` -- the whole document slice, identical for every
/// cursor into it -- and because YAML reaches neither raise at all
/// (`container_gap_ok`/`trailing_element_gap_ok` are `true`-returning
/// defaults there).
///
/// That is an argument about JSON's error being document-scoped, not a
/// property of the abstraction, so it is pinned here rather than left in a
/// doc comment: a format whose `malformed_delimiter_error` named the node
/// would make the delegation change which node is blamed, silently.
#[cfg(test)]
mod tail_gap_receiver_tests {
    use super::{
        child_tail_gap_ok, container_tail_gap_ok, DocumentCursor, DocumentFields, DocumentValue,
    };
    use crate::json::JsonIndex;

    /// A trailing `,` after a real last field (`{"a":1,}`, #2243) raises the
    /// same error whichever cursor reports it, so delegating the
    /// `Some(last_child)` arm is invisible to a caller.
    #[test]
    fn container_and_child_receivers_agree_on_a_trailing_comma_1803() {
        let json: &[u8] = br#"{"a":1,}"#;
        let index = JsonIndex::build(json);
        let container = index.root(json);
        let fields = container.value().as_object().expect("an object");
        // `DocumentFields::uncons`, not the inherent `JsonFields::uncons`:
        // only the trait form yields a `DocumentField` with a public
        // `value_cursor` -- the same distinction #1803's `lazy.rs`/`eval.rs`
        // call sites turn on.
        let (field, _) = DocumentFields::uncons(&fields).expect("one field");
        let last_child = field.value_cursor;

        let via_container = container_tail_gap_ok(&container, Some(&last_child), b'}')
            .expect_err("a trailing comma must raise");
        let via_child =
            child_tail_gap_ok(Some(&last_child), b'}').expect_err("a trailing comma must raise");

        assert_eq!(
            via_container, via_child,
            "the delegation in `container_tail_gap_ok` changes the raising cursor, so the two \
             must produce an identical error"
        );
        assert_eq!(
            via_container,
            last_child.malformed_delimiter_error(),
            "and both must be the raise the child's own cursor produces"
        );
        assert_eq!(
            container.malformed_delimiter_error(),
            last_child.malformed_delimiter_error(),
            "the premise the delegation rests on: for JSON, `malformed_delimiter_error` reports \
             the whole document, so the receiver cannot matter"
        );
    }

    /// The zero-child arm (`{,}`, #2211) is the one
    /// [`container_tail_gap_ok`] does *not* delegate -- only the container's
    /// own cursor can find the opening brace -- so it must still raise, and
    /// [`child_tail_gap_ok`] must still be blind to it. This is what makes
    /// the two helpers genuinely different rather than one wrapping the
    /// other.
    #[test]
    fn empty_container_arm_is_not_delegated_1803() {
        let json: &[u8] = br"{,}";
        let index = JsonIndex::build(json);
        let container = index.root(json);

        container_tail_gap_ok(&container, None, b'}')
            .expect_err("a stray comma with no real field must raise (#2211)");
        child_tail_gap_ok(
            None::<&crate::json::light::JsonCursor<'_, alloc::vec::Vec<u64>>>,
            b'}',
        )
        .expect("the value domain has no container cursor, so it cannot see `{,}`");
    }

    /// A well-formed object raises from neither -- the false-positive guard
    /// for both helpers.
    #[test]
    fn wellformed_object_raises_from_neither_1803() {
        let json: &[u8] = br#"{"a":1}"#;
        let index = JsonIndex::build(json);
        let container = index.root(json);
        let fields = container.value().as_object().expect("an object");
        // `DocumentFields::uncons`, not the inherent `JsonFields::uncons`:
        // only the trait form yields a `DocumentField` with a public
        // `value_cursor` -- the same distinction #1803's `lazy.rs`/`eval.rs`
        // call sites turn on.
        let (field, _) = DocumentFields::uncons(&fields).expect("one field");
        let last_child = field.value_cursor;

        container_tail_gap_ok(&container, Some(&last_child), b'}').expect("well-formed");
        child_tail_gap_ok(Some(&last_child), b'}').expect("well-formed");

        // A genuinely empty `{}` -- its own document, not `container` with
        // `None` passed for a field it actually has. That combination would
        // (correctly) raise: `container_gap_ok` would find `"a"` in the gap
        // after the brace, which is what it is for.
        let empty: &[u8] = br"{}";
        let empty_index = JsonIndex::build(empty);
        let empty_root = empty_index.root(empty);
        container_tail_gap_ok(&empty_root, None, b'}').expect("an empty `{}` is well-formed");
    }
}

/// #965 item 10: `key_display_string_kind` now asks
/// [`DocumentValue::decoded_key_str`] once where it used to ask
/// `string_decode_error()` and `key_string()` separately, decoding the same
/// key bytes twice on every well-formed key.
///
/// The saving is only legitimate if the fused accessor answers *identically*
/// on every shape either format can produce, so this pins the whole matrix
/// rather than the happy path: both formats' plain, escaped-but-decodable
/// and undecodable keys, JSON's #1194 structurally-invalid key, and every
/// YAML variant that reaches the `""` fallback by a different route (#222).
/// Each case is written against `key_display_string_kind`'s own
/// `(spelling, is_fallback)` output, which is what callers actually consume.
#[cfg(test)]
mod decoded_key_str_tests {
    use super::{
        ascii_key_hash, key_display_string_kind, key_hash, key_hash_of, key_is_malformed,
        DocumentValue,
    };
    use crate::json::JsonIndex;
    use crate::yaml::YamlIndex;

    /// `key_display_string_kind` of the first field's key of a JSON object.
    fn json_first_key(json: &[u8]) -> Option<(String, bool)> {
        let index = JsonIndex::build(json);
        let cursor = index.root(json);
        let fields = cursor.value().as_object().expect("an object");
        let (field, _) = fields.uncons().expect("at least one field");
        key_display_string_kind(&field.key()).map(|(key, fallback)| (key.into_owned(), fallback))
    }

    /// [`json_first_key`]'s counterpart for a single-document YAML mapping.
    fn yaml_first_key(yaml: &[u8]) -> Option<(String, bool)> {
        yaml_nth_key(yaml, 0)
    }

    /// [`yaml_first_key`] generalised to the `nth` field, so an alias key
    /// can be reached past the field that declares the anchor it names.
    fn yaml_nth_key(yaml: &[u8], nth: usize) -> Option<(String, bool)> {
        let index = YamlIndex::build(yaml).expect("valid YAML");
        let cursor = index.root(yaml);
        let mapping = cursor.first_child().expect("document content");
        let mut fields = mapping.value().as_object().expect("a mapping");
        for _ in 0..nth {
            let (_, rest) = fields.uncons().expect("enough fields");
            fields = rest;
        }
        let (field, _) = fields.uncons().expect("enough fields");
        key_display_string_kind(&field.key()).map(|(key, fallback)| (key.into_owned(), fallback))
    }

    #[test]
    fn json_plain_key_decodes_once_and_is_not_a_fallback_965() {
        assert_eq!(
            json_first_key(br#"{"a":1}"#),
            Some(("a".to_string(), false))
        );
    }

    /// The case the second decode was most expensive for: an escape forces
    /// `decode_escapes` to allocate, and the old two-call path allocated
    /// twice.
    #[test]
    fn json_escaped_key_that_decodes_is_not_a_fallback_965() {
        assert_eq!(
            json_first_key(br#"{"aAb":1}"#),
            Some(("aAb".to_string(), false))
        );
    }

    #[test]
    fn json_invalid_escape_key_still_falls_back_to_its_raw_span_965() {
        assert_eq!(
            json_first_key(br#"{"a\q":1}"#),
            Some(("a\\q".to_string(), true))
        );
    }

    #[test]
    fn json_lone_surrogate_key_still_falls_back_to_its_raw_span_965() {
        assert_eq!(
            json_first_key(br#"{"\ud800":1}"#),
            Some(("\\ud800".to_string(), true))
        );
    }

    /// A key the grammar never allowed (#1194) must stay `None` -- the
    /// caller's cue to raise -- and must not be confused with a decode
    /// failure now that both travel through one accessor.
    #[test]
    fn json_non_string_key_still_reports_none_965() {
        assert_eq!(json_first_key(br"{123: 1}"), None);
    }

    #[test]
    fn yaml_plain_key_decodes_once_and_is_not_a_fallback_965() {
        assert_eq!(yaml_first_key(b"a: 1\n"), Some(("a".to_string(), false)));
    }

    #[test]
    fn yaml_escaped_key_that_decodes_is_not_a_fallback_965() {
        assert_eq!(
            yaml_first_key(b"\"a\\u0041b\": 1\n"),
            Some(("aAb".to_string(), false))
        );
    }

    /// YAML has no `key_raw_source_span` override, so its decode-failure
    /// fallback is the empty spelling rather than JSON's raw span -- the
    /// asymmetry #1678 depends on, unchanged.
    #[test]
    fn yaml_undecodable_key_still_falls_back_to_empty_965() {
        assert_eq!(
            yaml_first_key(b"\"a\\qb\": 1\n"),
            Some((String::new(), true))
        );
    }

    /// An alias key resolves exactly one hop, the depth `keys`/`.` themselves
    /// resolve to (#1739). The `Alias` arm deliberately keeps the two-call
    /// path, so this pins that keeping it changed nothing.
    #[test]
    fn yaml_alias_key_to_a_string_resolves_one_hop_965() {
        assert_eq!(
            yaml_nth_key(b"a: &x foo\n*x: 1\n", 1),
            Some(("foo".to_string(), false))
        );
    }

    /// An alias to a non-scalar has no scalar spelling, so #222's rule
    /// applies: it stringifies to `""` rather than being dropped, and that
    /// `""` is *not* a decode-failure fallback.
    #[test]
    fn yaml_alias_key_to_a_mapping_stringifies_to_empty_965() {
        assert_eq!(
            yaml_nth_key(b"a: &x {p: 1}\n*x: 1\n", 1),
            Some((String::new(), false))
        );
    }

    /// An alias key whose target will not *decode* is a decode failure, not
    /// a #222 stringification -- the one YAML shape that reaches the
    /// `Alias` arm's preserved `string_decode_error` call and returns
    /// `Err`. Distinguishable from the case above only by `is_fallback`,
    /// since YAML has no raw-span override and both spell `""`.
    #[test]
    fn yaml_alias_key_to_an_undecodable_string_is_a_decode_failure_965() {
        assert_eq!(
            yaml_nth_key(b"a: &x \"b\\qc\"\n*x: 1\n", 1),
            Some((String::new(), true))
        );
    }

    /// #222 again, by the other route: an explicit complex key.
    #[test]
    fn yaml_complex_key_stringifies_to_empty_965() {
        assert_eq!(
            yaml_first_key(b"? [1, 2]\n: 1\n"),
            Some((String::new(), false))
        );
    }

    /// An owned `(spelling, is_fallback)` classification, as the helpers
    /// above return it.
    type OwnedKeyKind = Option<(String, bool)>;

    /// [`yaml_nth_key`] and [`DocumentValue::display_key_kind`] for the same
    /// key: `(key_display_string_kind, display_key_kind)`.
    fn yaml_nth_key_both(yaml: &[u8], nth: usize) -> (OwnedKeyKind, OwnedKeyKind) {
        let index = YamlIndex::build(yaml).expect("valid YAML");
        let cursor = index.root(yaml);
        let mapping = cursor.first_child().expect("document content");
        let mut fields = mapping.value().as_object().expect("a mapping");
        for _ in 0..nth {
            let (_, rest) = fields.uncons().expect("enough fields");
            fields = rest;
        }
        let (field, _) = fields.uncons().expect("enough fields");
        let key = field.key();
        let own = |kind: Option<(alloc::borrow::Cow<'_, str>, bool)>| {
            kind.map(|(k, fallback)| (k.into_owned(), fallback))
        };
        (
            own(key_display_string_kind(&key)),
            own(key.display_key_kind()),
        )
    }

    /// #2519: YAML's `display_key_kind` override must spell every key
    /// exactly as the trait default does and differ *only* in flagging a
    /// complex key's `""` as a fallback. A different spelling would change
    /// what a materialized map is keyed by on every yq route, not just
    /// which collisions raise.
    #[test]
    fn yaml_display_key_kind_flags_complex_keys_and_keeps_every_spelling_2519() {
        // (document, field index, expected display_key_kind flag)
        let cases: &[(&[u8], usize, bool)] = &[
            (b"a: 1\n", 0, false),
            (b"\"\": 1\n", 0, false),
            (b"\"a\\u0041b\": 1\n", 0, false),
            (b"\"a\\qb\": 1\n", 0, true),
            (b"a: &x foo\n*x : 1\n", 1, false),
            (b"a: &x {p: 1}\n*x : 1\n", 1, true),
            (b"a: &x [1]\n*x : 1\n", 1, true),
            (b"a: &x \"b\\qc\"\n*x : 1\n", 1, true),
            (b"? [1, 2]\n: 1\n", 0, true),
            (b"? {a: 1}\n: 1\n", 0, true),
            // An empty explicit key is an empty plain *scalar*, which yq
            // itself renders as `''` -- a genuine `""` key, so an ordinary
            // duplicate (the recorded duplicate-key collapse), not complex.
            (b"?\n: 1\n", 0, false),
        ];
        for &(yaml, nth, fallback) in cases {
            let label = String::from_utf8_lossy(yaml);
            let (default, yaml_own) = yaml_nth_key_both(yaml, nth);
            let (default_key, _) = default.expect("YAML never reports a #1194 key");
            let (own_key, own_fallback) = yaml_own.expect("YAML never reports a #1194 key");
            assert_eq!(own_key, default_key, "spelling changed for {label:?}");
            assert_eq!(own_fallback, fallback, "fallback flag for {label:?}");
        }
    }

    /// #1740: a YAML key with no scalar form has no hash, exactly as one that
    /// will not decode has none (#1385), so a duplicate-key collapse cannot merge
    /// two different complex keys that both spell `""`. The set of keys with no
    /// hash is the set #2519's `display_key_kind` flags as a fallback.
    #[test]
    fn yaml_complex_key_has_no_hash_1740() {
        // (document, field index, whether the key has no reliable identity)
        let cases: &[(&[u8], usize, bool)] = &[
            (b"a: 1\n", 0, false),
            (b"\"\": 1\n", 0, false),
            (b"\"a\\u0041b\": 1\n", 0, false),
            (b"\"a\\qb\": 1\n", 0, true),
            (b"a: &x foo\n*x : 1\n", 1, false),
            (b"a: &x {p: 1}\n*x : 1\n", 1, true),
            (b"a: &x [1]\n*x : 1\n", 1, true),
            (b"? [1, 2]\n: 1\n", 0, true),
            (b"? {a: 1}\n: 1\n", 0, true),
            (b"?\n: 1\n", 0, false),
        ];
        for &(yaml, nth, no_hash) in cases {
            let index = YamlIndex::build(yaml).expect("valid YAML");
            let cursor = index.root(yaml);
            let mapping = cursor.first_child().expect("document content");
            let mut fields = mapping.value().as_object().expect("a mapping");
            for _ in 0..nth {
                let (_, rest) = fields.uncons().expect("enough fields");
                fields = rest;
            }
            let (field, _) = fields.uncons().expect("enough fields");
            let key = field.key();
            assert_eq!(
                key_hash_of(&key).is_none(),
                no_hash,
                "{}",
                String::from_utf8_lossy(yaml)
            );
            assert_eq!(
                key.key_is_complex(),
                no_hash && key.string_decode_error().is_none(),
                "{}",
                String::from_utf8_lossy(yaml)
            );
        }
    }

    /// #2519's negative control: JSON keeps the trait default, so its
    /// `display_key_kind` is `key_display_string_kind` exactly, flag and
    /// #1194 `None` included -- jq mode's collision rule is unchanged.
    #[test]
    fn json_display_key_kind_is_the_default_classification_2519() {
        let docs: &[&[u8]] = &[
            br#"{"a":1}"#,
            br#"{"":1}"#,
            br#"{"a\q":1}"#,
            br#"{"\ud800":1}"#,
            br"{123: 1}",
        ];
        for &json in docs {
            let index = JsonIndex::build(json);
            let cursor = index.root(json);
            let fields = cursor.value().as_object().expect("an object");
            let (field, _) = fields.uncons().expect("at least one field");
            let key = field.key();
            assert_eq!(
                key.display_key_kind(),
                key_display_string_kind(&key),
                "{}",
                String::from_utf8_lossy(json)
            );
        }
    }

    /// `key_hash_of` and `key_is_malformed` answered from the same
    /// `string_decode_error()`/`key_string()` pair `key_display_string_kind`
    /// did, in two *different* hand-written orders, and both now ask
    /// `decoded_key_str` instead (#965 item 10).
    ///
    /// Both feed identity decisions -- `key_hash_of` decides what
    /// `collapse: true` treats as a duplicate (#1385's "a key that will not
    /// decode is never a duplicate"), `key_is_malformed` decides what raises
    /// as #1194 -- so an answer that shifts on any key shape is a silent
    /// data bug, not a cosmetic one. This asserts against the *pre-fusion
    /// bodies*, recomputed inline, rather than against expected constants:
    /// a constant would pin what the new code does, not that it still
    /// agrees with what the old code did.
    fn assert_fused_predicates_match_the_pair<V: DocumentValue>(key: &V, label: &str) {
        // `key_hash_of`'s pre-fusion body, raw-span fast path included --
        // that probe is unchanged, but the tail has to agree *behind* it.
        let was_hash = if let Some(hash) = key.key_raw_unescaped().and_then(ascii_key_hash) {
            Some(hash)
        } else if key.string_decode_error().is_some() || key.key_is_complex() {
            // `key_is_complex` is the one deliberate departure from the
            // pre-fusion body (#1740): a complex key's `""` is not an identity.
            None
        } else {
            key.key_string().map(|k| key_hash(k.as_bytes()))
        };
        assert_eq!(
            was_hash,
            key_hash_of(key),
            "key_hash_of disagrees on {label}"
        );

        // `key_is_malformed`'s pre-fusion body (#1677's reversed order).
        let was_malformed = key.key_string().is_none() && key.string_decode_error().is_none();
        assert_eq!(
            was_malformed,
            key_is_malformed(key),
            "key_is_malformed disagrees on {label}"
        );
    }

    /// Every JSON key shape the two predicates can be handed: escape-free
    /// ASCII (the #1514 raw-span fast path), non-ASCII and escaped keys
    /// (which fall past it), both decode-failure families, and the #1194
    /// non-string key.
    #[test]
    fn json_fused_predicates_match_the_old_pair_965() {
        for key in [
            r#""a""#,
            r#""""#,
            r#""\u0041""#,
            r#""a\/b""#,
            r#""\\""#,
            r#""\n""#,
            r#""\u0000""#,
            r#""\uD83D\uDE00""#,
            "\"\u{e9}\"",
            "\"\u{1f600}\"",
            r#""\q""#,
            r#""\ud800""#,
            r#""\udfff""#,
            r#""\ud800x""#,
            r#""\uZZZZ""#,
            r#""\u""#,
            "123",
            "true",
            "null",
        ] {
            let doc = alloc::format!("{{{key}:1}}");
            let bytes = doc.as_bytes();
            let index = JsonIndex::build(bytes);
            let cursor = index.root(bytes);
            let fields = cursor.value().as_object().expect("an object");
            let (field, _) = fields.uncons().expect("at least one field");
            assert_fused_predicates_match_the_pair(&field.key(), key);
        }
    }

    /// The YAML half, which matters more: YAML has no `key_raw_unescaped`
    /// override, so *every* key here lands on the fused call rather than the
    /// fast path. Covers both #222 fallback routes (complex key, alias to a
    /// non-scalar), the alias-to-string hop, and an alias whose target will
    /// not decode.
    #[test]
    fn yaml_fused_predicates_match_the_old_pair_965() {
        for doc in [
            "a: 1\n",
            "\"\": 1\n",
            "\"a\\u0041b\": 1\n",
            "'sq': 1\n",
            "123: 1\n",
            "true: 1\n",
            "null: 1\n",
            "~: 1\n",
            "\"\\\\\": 1\n",
            "\"\\n\": 1\n",
            "\"a\\qb\": 1\n",
            "\"\\ud800\": 1\n",
            "? [1, 2]\n: 1\n",
            "? {a: 1}\n: 1\n",
            "a: &x foo\n*x: 1\n",
            "a: &x {p: 1}\n*x: 1\n",
            "a: &x [1]\n*x: 1\n",
            "a: &x null\n*x: 1\n",
            "a: &x \"b\\qc\"\n*x: 1\n",
        ] {
            let bytes = doc.as_bytes();
            let index = YamlIndex::build(bytes).expect("valid YAML");
            let cursor = index.root(bytes);
            let mapping = cursor.first_child().expect("document content");
            let mut fields = mapping.value().as_object().expect("a mapping");
            while let Some((field, rest)) = fields.uncons() {
                assert_fused_predicates_match_the_pair(&field.key(), doc);
                fields = rest;
            }
        }
    }
}

#[cfg(test)]
mod node_id_reindex_tests {
    use super::DocumentCursor;
    use crate::jq::value::OwnedValue;
    use crate::jq::JqSemantics;
    use crate::json::JsonIndex;

    /// #2072 step 1: the throwaway document the reindex bridge builds
    /// (`eval::eval_path_context_pipe_owned`, and the same shape
    /// `--eval-all` goes through) gets its own token, so a `node_id`
    /// captured against the *source* document can be recognised as
    /// inapplicable there.
    ///
    /// The second half of the test is why the check has to be a token and
    /// cannot be a range test or a `same_node` comparison: BP positions are
    /// per-document integers, so an id from the source document is very
    /// often in range over in the throwaway one, names a different node
    /// there, and `same_node` -- which compares tree positions and has no
    /// notion of *which* tree -- cheerfully says the two are the same node.
    /// Nothing but the token separates them.
    #[test]
    fn a_reindexed_document_gets_its_own_token_2072() {
        let json: &[u8] = br#"{"a":[1,2,3],"b":{"c":4}}"#;
        let source = JsonIndex::build(json);
        let source_root = source.root(json);

        // The bridge's own two lines: an owned value, re-serialized with
        // `to_json_for_reindex` (not `to_json`, #561), re-indexed as a
        // fresh document.
        let owned = OwnedValue::Array(
            vec![OwnedValue::Int(1), OwnedValue::Int(2), OwnedValue::Int(3)].into(),
        );
        let reindexed_text = owned.to_json_for_reindex::<JqSemantics>().unwrap();
        let reindexed_bytes = reindexed_text.as_bytes();
        let reindexed = JsonIndex::build(reindexed_bytes);
        let reindexed_root = reindexed.root(reindexed_bytes);

        assert_ne!(
            source_root.document_token(),
            reindexed_root.document_token(),
            "the throwaway document must not answer to the source's token"
        );
        assert_eq!(
            reindexed_root.document_token(),
            reindexed_root
                .first_child()
                .expect("the reindexed array has children")
                .document_token(),
            "but it must agree with itself"
        );

        // An id that resolves in *both* documents to nodes at different
        // text positions -- i.e. genuinely different nodes.
        let confusable = (0..source.bp().len()).find(|&id| {
            match (source_root.at_node_id(id), reindexed_root.at_node_id(id)) {
                (Some(a), Some(b)) => a.text_position() != b.text_position(),
                _ => false,
            }
        });
        let id = confusable.expect(
            "two JSON documents this different must share at least one in-range BP position",
        );
        let from_source = source_root.at_node_id(id).expect("in range here");
        let from_reindexed = reindexed_root.at_node_id(id).expect("and in range there");
        assert!(
            from_source.same_node(&from_reindexed),
            "`same_node` compares tree positions and cannot see the document -- if this ever \
             stops holding, the comment above and `document_token`'s reason for existing both \
             need revisiting"
        );
        assert_ne!(
            from_source.document_token(),
            from_reindexed.document_token(),
            "the token is the only thing that separates them"
        );
    }
}

#[cfg(test)]
mod element_index_defaults_tests {
    use super::{DocumentElements, DocumentValue};
    use crate::json::light::{JsonCursor, JsonElements, StandardJson};
    use crate::json::JsonIndex;

    /// A format that implements only the required [`DocumentElements`]
    /// methods: delegates to JSON's and leaves `head_id`/`at_head_id` at
    /// their trait defaults.
    #[derive(Clone, Copy)]
    struct NoElementIndex<'a>(JsonElements<'a, Vec<u64>>);

    impl<'a> DocumentElements for NoElementIndex<'a> {
        type Value = StandardJson<'a, Vec<u64>>;
        type Cursor = JsonCursor<'a, Vec<u64>>;

        fn uncons(&self) -> Option<(Self::Value, Self)> {
            self.0.uncons().map(|(v, rest)| (v, Self(rest)))
        }

        fn uncons_cursor(&self) -> Option<(Self::Cursor, Self)> {
            self.0.uncons_cursor().map(|(c, rest)| (c, Self(rest)))
        }

        fn get(&self, index: usize) -> Option<Self::Value> {
            self.0.get(index)
        }

        fn is_empty(&self) -> bool {
            self.0.is_empty()
        }
    }

    /// A format without the element index answers no id and rebuilds no
    /// list, so the path-context element read (#4162) always walks for it.
    #[test]
    fn a_format_without_the_element_index_has_no_head_id_4162() {
        let json = br"[1, 2, 3]";
        let index = JsonIndex::build(json);
        let root = index.root(json);
        let elements = NoElementIndex(root.value().as_array().expect("an array"));
        assert!(!elements.is_empty());
        assert_eq!(elements.head_id(), None);
        assert!(elements.at_head_id(0).is_none());
        // The wrapper still reads the list it wraps: only the index is missing.
        let (first, rest) = elements.uncons().expect("a first element");
        assert_eq!(first.as_i64(), Some(1));
        assert_eq!(rest.get(0).and_then(|v| v.as_i64()), Some(2));
        let (cursor, _) = rest.uncons_cursor().expect("a second element");
        assert_eq!(cursor.value().as_i64(), Some(2));
    }

    /// Only a YAML document with no content prints as its header alone; a format with no header
    /// (JSON) always has a value line, so the trait default answers `false` (#5721).
    #[test]
    fn a_json_cursor_is_never_a_header_only_document_5721() {
        let json = br"null";
        let index = JsonIndex::build(json);
        assert!(!super::DocumentCursor::is_header_only_document(
            &index.root(json)
        ));
        assert!(!super::DocumentCursor::follows_byte_order_mark(
            &index.root(json)
        ));
    }
}

#[cfg(test)]
mod shadowed_value_tests {
    use super::{
        collapsed_fields, effective_fields, effective_fields_checked,
        effective_value_cursors_checked, repeat_plan_checked, DocumentValue,
    };
    use crate::json::JsonIndex;

    /// A wide object: twelve members, past `SMALL_OBJECT_FIELDS`, with `body`
    /// under the key `a` and then `a` again, holding 1.
    fn wide(body: &str) -> String {
        let pad: String = (0..10).map(|i| format!(r#""k{i}":{i},"#)).collect();
        format!(r#"{{"a":{body},{pad}"a":1}}"#)
    }

    /// #7427: every collapse whose caller reads the values it keeps reads the
    /// value a later occurrence of its key shadows, as jq's parser does, and
    /// refuses it when it is malformed. The key-only collapse
    /// (`keys_unsorted[n]`) reads no value, so it still answers, as it does
    /// for a malformed value no key shadows; yq mode keeps every occurrence,
    /// so nothing is shadowed.
    #[test]
    fn a_malformed_shadowed_value_is_read_by_every_value_collapse_7427() {
        let mut docs: Vec<String> = [
            r#"{"a":tru,"b":2,"a":1}"#,
            r#"{"a":[1,,2],"a":1}"#,
            r#"{"a":{x},"a":1}"#,
            r#"{"a":1,"a":tru,"a":2}"#,
            r#"{"a":"\q","a":1}"#,
        ]
        .map(String::from)
        .to_vec();
        docs.push(wide("tru"));
        docs.push(wide("[1,,2]"));
        for doc in &docs {
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let fields = root.value().as_object().expect(doc);
            assert!(effective_fields(&fields, true).is_err(), "{doc}");
            assert!(effective_fields_checked(&fields, true).is_err(), "{doc}");
            assert!(
                effective_value_cursors_checked(&fields, true, false).is_err(),
                "{doc}"
            );
            assert!(repeat_plan_checked(&fields, true, false).is_err(), "{doc}");
            assert!(collapsed_fields(&fields).is_some(), "{doc}");
            assert!(effective_fields(&fields, false).is_ok(), "{doc}");
        }
    }

    /// The other side of the check: a repeated key over well-formed values
    /// still collapses to its first position and last value, a malformed value
    /// that wins is the reader's to refuse, not the collapse's, and an object
    /// that repeats nothing never reaches the check.
    #[test]
    fn a_well_formed_shadowed_value_still_collapses_7427() {
        for (doc, want, first) in [
            (
                r#"{"a":[1,{"b":null}],"b":2,"a":3}"#.to_string(),
                2,
                Some(3),
            ),
            (r#"{"a":1,"a":tru}"#.to_string(), 1, None),
            (r#"{"a":tru,"b":2}"#.to_string(), 2, None),
            (wide("[1,{\"x\":2}]"), 11, Some(1)),
        ] {
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let fields = root.value().as_object().expect(&doc);
            let kept = effective_fields(&fields, true).expect(&doc);
            assert_eq!(kept.len(), want, "{doc}");
            assert_eq!(
                effective_value_cursors_checked(&fields, true, false)
                    .expect(&doc)
                    .len(),
                want,
                "{doc}"
            );
            assert!(repeat_plan_checked(&fields, true, false).is_ok(), "{doc}");
            if let Some(first) = first {
                assert_eq!(kept[0].value.as_i64(), Some(first), "{doc}: the last value");
            }
        }
    }
}

#[cfg(test)]
mod cursors_validation_tests {
    use alloc::string::String;
    use indexmap::IndexMap;

    use super::{
        checked_cursors_key, checked_cursors_key_lazy, effective_value_cursors_checked,
        member_delimiters_ok, repeat_plan_checked, resolve_display_key, resolve_display_key_shared,
        DisplayKeyGuard, DocumentCursor, DocumentFields, DocumentValue, LazyKeyLedger,
    };
    use crate::jq::{JqSemantics, YqSemantics};
    use crate::json::light::JsonFields;
    use crate::json::JsonIndex;
    use crate::yaml::{YamlFields, YamlIndex};

    /// #8350: `checked_cursors_key`, `checked_cursors_key_lazy`, and `member_delimiters_ok`
    /// agree with `DocumentField::checked_key`, `DocumentField::checked_key_lazy`, and
    /// `DocumentField::delimiters_ok` across valid and malformed JSON objects (missing `:`,
    /// missing/doubled `,`, non-string key, colliding undecodable keys, duplicate keys).
    #[test]
    fn cursor_helpers_agree_with_document_field_on_json_8350() {
        let docs: [&[u8]; 10] = [
            br#"{"a":1,"b":[1,2],"c":{"d":"x"}}"#,
            br#"{"\u0061":1,"a\nb":2,"a":3}"#,
            br"{}",
            br#"{"a" 1,"b":2}"#,
            br#"{"a":1 "b":2}"#,
            br#"{"a":1,,"b":2}"#,
            br#"{,"a":1}"#,
            br"{123:1}",
            br#"{"a":1,"\ud800":2,"\ud800":3}"#,
            br#"{"a":1,"\q":2,"\q":3}"#,
        ];
        for doc in docs {
            let index = JsonIndex::build(doc);
            let root = index.root(doc);
            let fields = root.value().as_object().expect("fixture is an object");

            // Eager checked_key vs checked_cursors_key (both with value = Some and None).
            let mut f_field = fields;
            let mut f_cur = fields;
            let mut map_a: IndexMap<String, ()> = IndexMap::new();
            let mut map_b: IndexMap<String, ()> = IndexMap::new();
            let mut map_c: IndexMap<String, ()> = IndexMap::new();
            let mut guard_a = DisplayKeyGuard::default();
            let mut guard_b = DisplayKeyGuard::default();
            let mut guard_c = DisplayKeyGuard::default();
            let mut ledger_a = LazyKeyLedger::default();
            let mut ledger_b = LazyKeyLedger::default();
            let mut is_first = true;
            let mut consumed = 0usize;

            while let (Some((field, rest_a)), Some((kc, vc, rest_b))) =
                (DocumentFields::uncons(&f_field), f_cur.uncons_cursors())
            {
                let k = kc.value();
                let v = vc.value();
                assert_eq!(
                    field.delimiters_ok::<JsonFields<'_, Vec<u64>>>(is_first),
                    member_delimiters_ok::<JsonFields<'_, Vec<u64>>>(
                        &k,
                        &kc,
                        Some(&v),
                        &vc,
                        is_first
                    ),
                    "{}",
                    String::from_utf8_lossy(doc)
                );
                assert_eq!(
                    field.delimiters_ok::<JsonFields<'_, Vec<u64>>>(is_first),
                    member_delimiters_ok::<JsonFields<'_, Vec<u64>>>(&k, &kc, None, &vc, is_first),
                    "{}",
                    String::from_utf8_lossy(doc)
                );

                let res_field = field
                    .checked_key::<JqSemantics, _, _>(&f_field, &map_a, &mut guard_a, is_first)
                    .map_err(|e| e.message);
                let res_cur_val = checked_cursors_key::<JqSemantics, _, _>(
                    &k,
                    &kc,
                    Some(&v),
                    &vc,
                    &f_cur,
                    &map_b,
                    &mut guard_b,
                    is_first,
                )
                .map_err(|e| e.message);
                let res_cur_none = checked_cursors_key::<JqSemantics, _, _>(
                    &k,
                    &kc,
                    None,
                    &vc,
                    &f_cur,
                    &map_c,
                    &mut guard_c,
                    is_first,
                )
                .map_err(|e| e.message);
                assert_eq!(res_field, res_cur_val, "{}", String::from_utf8_lossy(doc));
                assert_eq!(res_field, res_cur_none, "{}", String::from_utf8_lossy(doc));

                let lazy_field = field
                    .checked_key_lazy::<JqSemantics, _>(
                        &f_field,
                        || Some(fields),
                        consumed,
                        &mut ledger_a,
                    )
                    .map_err(|e| e.message);
                let lazy_cur = checked_cursors_key_lazy::<JqSemantics, _>(
                    &k,
                    &kc,
                    None,
                    &vc,
                    &f_cur,
                    || Some(fields),
                    consumed,
                    &mut ledger_b,
                )
                .map_err(|e| e.message);
                assert_eq!(lazy_field, lazy_cur, "{}", String::from_utf8_lossy(doc));

                if let Ok(key) = res_field {
                    map_a.insert(key.clone(), ());
                    map_b.insert(key.clone(), ());
                    map_c.insert(key, ());
                }
                f_field = rest_a;
                f_cur = rest_b;
                is_first = false;
                consumed += 1;
            }
            assert!(
                DocumentFields::uncons(&f_field).is_none() && f_cur.uncons_cursors().is_none(),
                "walks ended out of lockstep: {}",
                String::from_utf8_lossy(doc)
            );
            assert_eq!(DocumentFields::len(&fields), consumed);
        }

        // `effective_value_cursors_checked` and `DocumentFields::keys` reject malformed delimiters.
        for bad in [
            br#"{"a" 1}"#.as_slice(),
            br#"{"a":1 "b":2}"#.as_slice(),
            br#"{"a":1,,"b":2}"#.as_slice(),
            br"{123:1}".as_slice(),
        ] {
            let index = JsonIndex::build(bad);
            let fields = index.root(bad).value().as_object().expect("object");
            assert!(
                effective_value_cursors_checked(&fields, true, false).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
            assert!(
                DocumentFields::keys(&fields).is_err(),
                "{}",
                String::from_utf8_lossy(bad)
            );
        }
    }

    /// #8350: `checked_cursors_key`, `checked_cursors_key_lazy`, `DocumentFields::len`,
    /// `DocumentFields::keys`, `RepeatPlan::value_cursors`, and `effective_value_cursors_checked`
    /// agree across YAML mappings (plain, anchors/aliases, merge keys, complex keys, duplicates).
    #[test]
    fn cursor_helpers_agree_with_document_field_on_yaml_8350() {
        let docs = [
            "a: 1\nb: [1, 2]\nc: {d: x}\n",
            "a: &x {k: 1}\nb: *x\nc: &y 2\nd: *y\n",
            "base: &b {a: 1, b: 2}\nm:\n  <<: *b\n  b: 3\n  c: 4\n",
            "? [1, 2]\n: v\n? {k: 1}\n: w\nz: 0\n",
            "a: 1\nb: 2\na: 3\n",
            "{}\n",
        ];
        for doc in docs {
            let index = YamlIndex::build(doc.as_bytes()).expect("valid yaml");
            let root = index
                .root(doc.as_bytes())
                .first_child()
                .expect("document content");
            let mut visited_mappings = 0usize;
            let mut stack = alloc::vec![root];
            while let Some(c) = stack.pop() {
                let value = c.value();
                let Some(fields) = value.as_object() else {
                    continue;
                };
                visited_mappings += 1;
                let mut f_field = fields.clone();
                let mut f_cur = fields.clone();
                let mut map_a: IndexMap<String, ()> = IndexMap::new();
                let mut map_b: IndexMap<String, ()> = IndexMap::new();
                let mut guard_a = DisplayKeyGuard::default();
                let mut guard_b = DisplayKeyGuard::default();
                let mut ledger_a = LazyKeyLedger::default();
                let mut ledger_b = LazyKeyLedger::default();
                let mut is_first = true;
                let mut consumed = 0usize;

                while let (Some((field, rest_a)), Some((kc, vc, rest_b))) =
                    (DocumentFields::uncons(&f_field), f_cur.uncons_cursors())
                {
                    let k = kc.value();
                    let v = vc.value();
                    assert_eq!(
                        field.delimiters_ok::<YamlFields<'_, Vec<u64>>>(is_first),
                        member_delimiters_ok::<YamlFields<'_, Vec<u64>>>(
                            &k,
                            &kc,
                            Some(&v),
                            &vc,
                            is_first
                        ),
                        "{doc:?}"
                    );
                    let res_a = field
                        .checked_key::<JqSemantics, _, _>(&f_field, &map_a, &mut guard_a, is_first)
                        .map_err(|e| e.message);
                    let res_b = checked_cursors_key::<JqSemantics, _, _>(
                        &k,
                        &kc,
                        None,
                        &vc,
                        &f_cur,
                        &map_b,
                        &mut guard_b,
                        is_first,
                    )
                    .map_err(|e| e.message);
                    assert_eq!(res_a, res_b, "{doc:?}");

                    let lazy_a = field
                        .checked_key_lazy::<JqSemantics, _>(
                            &f_field,
                            || Some(fields.clone()),
                            consumed,
                            &mut ledger_a,
                        )
                        .map_err(|e| e.message);
                    let lazy_b = checked_cursors_key_lazy::<JqSemantics, _>(
                        &k,
                        &kc,
                        None,
                        &vc,
                        &f_cur,
                        || Some(fields.clone()),
                        consumed,
                        &mut ledger_b,
                    )
                    .map_err(|e| e.message);
                    assert_eq!(lazy_a, lazy_b, "{doc:?}");

                    if let Ok(key) = res_a {
                        map_a.insert(key.clone(), ());
                        map_b.insert(key, ());
                    }
                    stack.push(vc);
                    f_field = rest_a;
                    f_cur = rest_b;
                    is_first = false;
                    consumed += 1;
                }
                assert!(
                    DocumentFields::uncons(&f_field).is_none() && f_cur.uncons_cursors().is_none(),
                    "walks ended out of lockstep: {doc:?}"
                );
                assert_eq!(DocumentFields::len(&fields), consumed, "{doc:?}");
                assert_eq!(
                    DocumentFields::keys(&fields).expect("keys").len(),
                    consumed,
                    "{doc:?}"
                );
                if let Some(plan) = repeat_plan_checked(&fields, true, false).expect("plan") {
                    let planned = plan.value_cursors(&fields);
                    let direct = effective_value_cursors_checked(&fields, true, false)
                        .expect("effective cursors");
                    assert_eq!(planned.len(), direct.len(), "{doc:?}");
                    for (a, b) in planned.iter().zip(direct.iter()) {
                        assert!(a.same_node(b), "{doc:?}");
                    }
                }
            }
            assert!(
                visited_mappings > 0,
                "YAML fixture must exercise at least one mapping: {doc:?}"
            );
        }
    }

    /// #8511: `EvalSemantics::RAISE_ON_UNDECODABLE_KEY` makes `resolve_display_key` raise a decode
    /// failure in yq mode while keeping jq mode's lossy fallback, complex YAML keys (#222/#2519),
    /// and JSON-sourced invalid-UTF-8 keys (#4536) intact.
    #[test]
    fn resolve_display_key_respects_raise_on_undecodable_key_8511() {
        // 1. JSON object with undecodable key (`\q`, `\u00zz`, `\uD83D\u00zz`).
        for doc in [
            br#"{"a\q":1}"#.as_slice(),
            br#"{"\u00zz":1}"#.as_slice(),
            br#"{"\uD83D\u00zz":1}"#.as_slice(),
        ] {
            let index = JsonIndex::build(doc);
            let fields = index.root(doc).value().as_object().expect("object");
            let (kc, _, _) = fields.uncons_cursors().expect("first field");
            let kv = kc.value();
            let map: IndexMap<String, ()> = IndexMap::new();
            let mut jq_guard = DisplayKeyGuard::default();
            let mut yq_guard = DisplayKeyGuard::default();
            assert!(
                resolve_display_key::<JqSemantics, _, _>(&kv, &map, &mut jq_guard)
                    .unwrap()
                    .is_some(),
                "jq mode keeps lossy fallback"
            );
            let err = resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut yq_guard)
                .expect_err("yq mode raises on undecodable JSON key");
            assert!(err.is_decode_failure(), "{err:?}");
        }

        // 1b. JsonIndex bridge (`--slurp`, `--eval-all`, `--inplace`, `load("f.json")`) preserves
        // #4536 invalid-UTF-8 keys and #3589 lone-high-surrogate keys in yq mode.
        for (doc, want) in [
            (&b"{\"x\xe4y\":1}"[..], "x\u{fffd}y"),
            (&b"{\"x\xe4\\ny\":1}"[..], "x\u{fffd}\ny"),
            (&b"{\"\\uD800\":1}"[..], "\u{fffd}"),
            (&b"{\"\\uD83D\\u0041\":1}"[..], "\u{fffd}A"),
            (&b"{\"\\uD83D\\uDE00\":1}"[..], "\u{1f600}"),
        ] {
            let index = JsonIndex::build(doc);
            let fields = index.root(doc).value().as_object().expect("object");
            let (kc, _, _) = fields.uncons_cursors().expect("first field");
            let kv = kc.value();
            let map: IndexMap<String, ()> = IndexMap::new();
            assert_eq!(
                resolve_display_key::<YqSemantics, _, _>(
                    &kv,
                    &map,
                    &mut DisplayKeyGuard::default()
                )
                .unwrap()
                .as_deref(),
                Some(want),
                "JsonIndex yq key for {doc:?}"
            );
        }

        // 2. Library YAML index with undecodable key raises in yq mode, keeps fallback in jq mode.
        let bad_yaml = b"\"a\\qb\": 1\n";
        let index = YamlIndex::build(bad_yaml).expect("library build");
        let root = index.root(bad_yaml).first_child().expect("doc");
        let fields = root.value().as_object().expect("mapping");
        let (kc, _, _) = fields.uncons_cursors().expect("first field");
        let kv = kc.value();
        let map: IndexMap<String, ()> = IndexMap::new();
        assert_eq!(
            resolve_display_key::<JqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
                .unwrap()
                .as_deref(),
            Some("")
        );
        let err =
            resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
                .expect_err("yq mode raises on undecodable YAML key");
        assert!(err.is_decode_failure(), "{err:?}");

        // 3. Complex YAML key (`? [1]`) is NOT a decode failure: stays `""` in yq mode.
        let complex_yaml = b"? [1]\n: 2\n";
        let index = YamlIndex::build(complex_yaml).expect("build");
        let root = index.root(complex_yaml).first_child().expect("doc");
        let fields = root.value().as_object().expect("mapping");
        let (kc, _, _) = fields.uncons_cursors().expect("first field");
        let kv = kc.value();
        let map: IndexMap<String, ()> = IndexMap::new();
        assert_eq!(
            resolve_display_key::<YqSemantics, _, _>(&kv, &map, &mut DisplayKeyGuard::default())
                .unwrap()
                .as_deref(),
            Some("")
        );

        // 4. JSON-sourced invalid-UTF-8 key (#4536) and lone-surrogate key (#3589) still decode to
        // U+FFFD in yq mode.
        for (doc, want) in [
            (&b"{\"x\xe4y\":1}"[..], "x\u{fffd}y"),
            (&b"{\"\\uD800\":1}"[..], "\u{fffd}"),
        ] {
            let index = YamlIndex::build_json_sourced(doc).expect("build_json_sourced");
            let root = index.root(doc).first_child().expect("doc");
            let fields = root.value().as_object().expect("mapping");
            let (kc, _, _) = fields.uncons_cursors().expect("first field");
            let kv = kc.value();
            let map: IndexMap<String, ()> = IndexMap::new();
            assert_eq!(
                resolve_display_key::<YqSemantics, _, _>(
                    &kv,
                    &map,
                    &mut DisplayKeyGuard::default()
                )
                .unwrap()
                .as_deref(),
                Some(want)
            );
        }
    }

    /// Step 5e of ADR-0034 (#6547): in yq mode, `DisplayKeyGuard` and `LazyKeyLedger` allow
    /// multiple collection keys (and a collection key beside `""`) in one mapping, while jq mode
    /// still rejects them and yq mode still rejects colliding non-string alias keys.
    #[test]
    fn display_key_guard_allows_collection_keys_in_yq_mode_only_6547() {
        fn check<S: crate::jq::EvalSemantics>(yaml: &str, expect_ok: bool) {
            let index = YamlIndex::build(yaml.as_bytes()).expect("valid yaml");
            let root = index.root(yaml.as_bytes()).first_child().expect("doc");
            let fields = root.value().as_object().expect("mapping");
            let (mut map, mut shared) = (IndexMap::<String, ()>::new(), IndexMap::new());
            let (mut g1, mut g2) = (DisplayKeyGuard::default(), DisplayKeyGuard::default());
            let mut ledger = LazyKeyLedger::default();
            let (mut errs, mut f, mut n) = ([None, None, None], fields.clone(), 0);
            while let Some((kc, vc, rest)) = f.uncons_cursors() {
                let kv = kc.value();
                if errs[0].is_none() {
                    match resolve_display_key::<S, _, _>(&kv, &map, &mut g1) {
                        Ok(k) => {
                            map.insert(k.expect("key"), ());
                        }
                        Err(e) => errs[0] = Some(e.message),
                    }
                }
                if errs[1].is_none() {
                    match resolve_display_key_shared::<S, _, _>(&kv, &shared, &mut g2) {
                        Ok(k) => {
                            shared.insert(k.expect("key").into_string(), ());
                        }
                        Err(e) => errs[1] = Some(e.message),
                    }
                }
                if errs[2].is_none() {
                    errs[2] = checked_cursors_key_lazy::<S, _>(
                        &kv,
                        &kc,
                        None,
                        &vc,
                        &f,
                        || Some(fields.clone()),
                        n,
                        &mut ledger,
                    )
                    .err()
                    .map(|e| e.message);
                }
                (f, n) = (rest, n + 1);
            }
            for err in errs {
                if expect_ok {
                    assert_eq!(err, None, "{yaml:?}");
                } else {
                    assert!(err.expect(yaml).contains("ambiguous"), "{yaml:?}");
                }
            }
        }
        for yaml in [
            "? [1, 2]\n: a\n? [3, 4]\n: b\n",
            "? {a: 1}\n: a\n? {b: 2}\n: b\n",
            "? [1, 2]\n: a\n\"\": b\n",
            "\"\": a\n? [1, 2]\n: b\n",
        ] {
            check::<YqSemantics>(yaml, true);
            check::<JqSemantics>(yaml, false);
        }
        for yaml in [
            "k: &k [1]\nj: &j [2]\n*k : a\n*j : b\n",
            "k: &k [1]\n*k : a\n? [2]\n: b\n",
            "k: &k [1]\n? [2]\n: b\n*k : a\n",
        ] {
            check::<YqSemantics>(yaml, false);
        }
    }
}
