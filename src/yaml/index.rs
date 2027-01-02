//! YAML index structures for efficient navigation.
//!
//! Holds the semi-index (IB, BP, TY) and provides rank/select operations.

#[cfg(not(test))]
use alloc::{string::String, vec::Vec};

#[cfg(not(test))]
use alloc::collections::BTreeMap;

#[cfg(test)]
use std::collections::BTreeMap;

use core::cell::OnceCell;

use crate::trees::{BalancedParens, WithCsPoppy};
use crate::util::broadword::select_in_word;

use super::advance_positions::{build_cumulative_rank, OpenPositions};
use super::block_unicode::unicode_break_len;
use super::end_positions::EndPositions;
use super::error::YamlError;
use super::light::{YamlCursor, FIRST_DOCUMENT_BP};
use super::parser::{
    build_semi_index, build_semi_index_json_strict, build_semi_index_yq,
    build_semi_index_yq_allow_controls, build_semi_index_yq_controls_no_head,
    build_semi_index_yq_lossy_escapes, build_semi_index_yq_no_head, EmptyDocument, NodeComments,
    SemiIndex,
};
use super::starts_seq_entry;

/// Index structures for navigating YAML.
///
/// The type parameter `W` controls how the underlying data is stored:
/// - `Vec<u64>` for owned data (built from YAML text)
/// - `&[u64]` for borrowed data (e.g., from mmap)
///
/// Unlike JSON, YAML uses [`WithCsPoppy`] for the balanced parentheses structure
/// because YAML has more BP opens than IB bits (containers don't have IB bits),
/// requiring efficient select1 queries for offset-to-BP lookups.
#[derive(Clone, Debug)]
pub struct YamlIndex<W = Vec<u64>> {
    /// Interest bits - marks positions of structural elements
    ib: W,
    /// Number of valid bits in IB
    ib_len: usize,
    /// Cumulative popcount for IB. O(1) rank via single array lookup.
    ib_rank: Vec<u32>,
    /// Balanced parentheses - encodes the YAML structure as a tree.
    /// Uses WithCsPoppy for O(1) select1 queries needed by find_bp_at_text_pos.
    bp: BalancedParens<W, WithCsPoppy>,
    /// Type bits - 0 = mapping, 1 = sequence at each container position
    ty: W,
    /// Number of valid bits in TY
    #[allow(dead_code)] // STYLE-0005: index metadata field retained for parity with ib_len
    ty_len: usize,
    /// Memory-efficient BP open index to text position mapping.
    /// Uses Advance Index encoding for ~1.5× compression when positions are monotonic,
    /// otherwise falls back to `Vec<u32>` for non-monotonic cases (explicit keys, etc.).
    open_positions: OpenPositions,
    /// End positions for scalars using memory-efficient encoding.
    /// Uses Advance Index encoding for ~5× compression when end positions are monotonic,
    /// otherwise falls back to `Vec<u32>`.
    bp_to_text_end: EndPositions,
    /// Container markers - 1 if BP position has a TY entry (is a mapping or sequence)
    containers: W,
    /// Cumulative popcount for containers. O(1) rank via single array lookup.
    containers_rank: Vec<u32>,
    /// Anchor definitions: anchor name → BP position of the anchored value
    anchors: BTreeMap<String, usize>,
    /// Reverse anchor mapping: BP position → anchor name (for metadata access)
    bp_to_anchor: BTreeMap<usize, String>,
    /// Alias references: BP position of alias → target BP position (resolved at parse time)
    aliases: BTreeMap<usize, usize>,
    /// Explicit source tags: BP position → raw tag text (`"!!str"`, `"!custom"`, etc.).
    ///
    /// Unlike anchors, a tag has no forward name→position map: nothing
    /// resolves to a tag by reference the way an alias resolves to an
    /// anchor, so this is a single side table, not three (#224).
    tags: BTreeMap<usize, String>,
    /// BP position of a property-bearing node → byte offset of its first
    /// `&anchor`/`!tag` token (#2712). Only `line`/`column` read it; every
    /// navigation and streaming path keeps using `open_positions` (the value).
    property_starts: BTreeMap<usize, usize>,
    /// BP position of an empty document's null → where yq places it (#8618). Only
    /// `succinctly yq`'s `line`/`column` read it; see [`Self::empty_document_end`].
    empty_documents: BTreeMap<usize, EmptyDocument>,
    /// Text offset of the `|`/`>` of every block scalar that holds NEL, LS or PS, sorted (#6369).
    /// go-yaml ends a line at those as at `\n`, so such a scalar is read line by line with them as
    /// breaks; every other block scalar is read as before, and almost every document lists none.
    unicode_block_scalars: Vec<usize>,
    /// Head/line/foot comments, keyed by the BP position of the owning node.
    /// See [`NodeComments`].
    comments: BTreeMap<usize, NodeComments>,
    /// Index in the first document root's `head` comments where its attached block joins the
    /// detached block(s) above it with no line break (#7089): see [`SemiIndex::first_doc_head_glue`].
    first_doc_head_glue: Option<usize>,
    /// Index in the first document root's `foot` comments where the content node's foot joins the
    /// document node's foot with no line break (#7089): see [`SemiIndex::first_doc_foot_glue`].
    first_doc_foot_glue: Option<usize>,
    /// Line starts for line/column lookup (built lazily on first use).
    /// Only needed by `to_line_column()` and `to_offset()` (used by the
    /// `yq-locate` CLI and the `at_position` jq builtin).
    lines: OnceCell<crate::text::LineIndex>,
    /// Which blocks of the text may hold presentation a copied node carries (ADR-0030 P2, #5429),
    /// each read on the first ask: see [`Self::document_may_hold_presentation`] and
    /// [`Self::may_hold_presentation`].
    presentation_blocks: OnceCell<PresentationBlocks>,
    /// Set via [`Self::mark_json_sourced`] when this index's text is
    /// JSON, not genuine YAML, run through this parser only because JSON
    /// is a syntactic subset of YAML's flow grammar (#996).
    ///
    /// Read by [`YamlCursor`]'s M2 streaming formatters
    /// (`stream_resolved_scalar_as_json`/`stream_yaml_string_value`) to
    /// switch a float scalar's rendering from YAML's literal-spelling
    /// preservation to real yq's JSON-input convention (always
    /// re-serialize through `f64`, matching [`format_float_yq`] /
    /// bare-`Display` -- never preserve `1.50`'s trailing zero or `1e2`'s
    /// exponent notation). Carried on the index itself (read via
    /// `YamlCursor`'s existing `&YamlIndex` reference) rather than as a
    /// parameter threaded through every streaming call site, since the
    /// M2 formatters recurse through the entire `Expr`-independent value
    /// tree and back through `DocumentCursor`'s trait methods (shared
    /// with the unrelated `JsonCursor` implementor) -- a field on the one
    /// struct already in scope everywhere it's needed avoids a much
    /// larger, cross-crate signature change for the same effect.
    ///
    /// Also read by [`Self::may_have_merge_keys`]: a JSON-sourced index has no merge key (#3600).
    canonicalize_numbers: bool,
    /// Set by the `build_yq*` constructors: a plain scalar also resolves as a number in the
    /// go-yaml spellings yq calculates with (#8594, [`crate::yaml::resolve_plain_yq`]).
    /// [`Self::build`] leaves it off, so the library keeps the YAML 1.2 core schema.
    yq_numbers: bool,
    /// The text is a transcode of a format whose nodes carry no style (#7031): `-p props`, whose
    /// values yq quotes only as its encoder needs. See [`Self::mark_style_less`].
    style_less: bool,
    /// Whether the leading header the first document re-emits verbatim
    /// (#2795; `YamlCursor::stream_yaml_as_document`) keeps its `---`
    /// lines. On by default; real yq's `-N` drops them along with every
    /// other document separator, so the CLI clears this once after `build`.
    /// Carried here for the same reason as `canonicalize_numbers` above.
    header_doc_markers: bool,
    /// Whether a mapping's rendering expands only an alias-valued `<<` source (#4987), as real
    /// yq's does; set by [`Self::render_merges_through_aliases_only`]. Off by default: the
    /// merged view then lists an inline-mapping source's keys too. Carried here for the same
    /// reason as `canonicalize_numbers` above.
    merge_rendering_aliases_only: bool,
    /// Also use `MergeView::JsonRendering` in `YamlFields::rendered()` for `from_yaml`/`env()` (#9237).
    pub(crate) owned_merges_aliases_only: bool,
    /// Whether the text is the empty document the CLI makes up for an input that held none (#5008), set by
    /// [`Self::mark_synthesized_empty`]: its line break is not a blank line of the input, so a write over it
    /// prints none. Off by default.
    synthesized_empty: bool,
    /// Whether the text is a value the run wrote and reads again, set by [`Self::mark_rewritten`].
    rewritten: bool,
    /// Whether the text was read as yq reads an input whose byte-order mark was dropped (#5357), set
    /// by [`Self::build_yq_after_bom`]: there is no header, so a first document with no content
    /// prints as a document of its own, not as the header's line break. Off by default.
    after_bom: bool,
    /// Whether yq reads the text with no header for its `line`/`column`, set by
    /// [`Self::mark_read_without_header`] (#8618). Off by default.
    read_without_header: bool,
    /// Whether the text was read with yq's header preprocessing, set by
    /// [`Self::mark_slurped_header`]. Off by default.
    slurped_header: bool,
    /// Whether any node carries a standalone head/foot comment (#2795).
    /// The streaming emitter consults this once per node before looking up
    /// either list, so a comment-free document -- the common case, and the
    /// one where the lookups would be pure overhead -- pays one predictable
    /// branch per node instead of two map probes (measured +2% median,
    /// +5% on sequences, before this gate).
    has_standalone_comments: bool,
    /// Whether any node carries a trailing same-line comment, settled when the index is built
    /// (#6737).
    has_line_comments: bool,
    /// The leading header's byte length (#2795; see
    /// `light.rs`'s `yq_header_len`), measured once on first use since every
    /// standalone-comment write site consults it to keep a comment the
    /// header already printed from printing a second time.
    yq_header: OnceCell<(usize, bool)>,
    /// Whether the indexed text is pure ASCII, measured once on first use (#4364). A column
    /// that counts characters ([`Self::to_line_char_column`]) is the byte column in that
    /// case, so an ASCII document pays one scan for the whole run and no per-call prefix walk.
    text_is_ascii: OnceCell<bool>,
    /// Whether the indexed text could spell a `<<` merge key, measured once on first use (#4102);
    /// see [`Self::may_have_merge_keys`].
    may_have_merge_keys: OnceCell<bool>,
    /// Memo for [`Self::may_have_long_key`].
    may_have_long_key: OnceCell<bool>,
    /// Memo for [`Self::may_hold_bad_int`].
    may_hold_bad_int: OnceCell<bool>,
    /// Memo for [`Self::may_hold_bare_text`].
    may_hold_bare_text: OnceCell<bool>,
    /// The BP position of every document's content node, in document order, measured once on
    /// first use (#4871); see [`Self::document_starts`].
    document_starts: OnceCell<Vec<usize>>,
    /// The leading lines (and the same-line columns of the first content line) real yq does not
    /// count when it numbers `line`/`column`, measured once on first use (#4363; see
    /// `light.rs`'s `yq_position_preamble`).
    yq_preamble: OnceCell<(usize, usize)>,
    /// Where each U+0085, U+2028 and U+2029 of the text ends, in order, measured once on first use
    /// (#8703); see [`Self::unicode_break_ends`].
    unicode_break_ends: OnceCell<Vec<usize>>,
}

/// Build cumulative popcount index for IB.
#[inline]
fn build_ib_rank(words: &[u64]) -> Vec<u32> {
    build_cumulative_rank(words)
}

/// Build cumulative popcount index for containers.
#[inline]
fn build_containers_rank(words: &[u64]) -> Vec<u32> {
    build_cumulative_rank(words)
}

impl YamlIndex<Vec<u64>> {
    /// Build a YAML index from YAML text.
    ///
    /// This parses the YAML to build the interest bits (IB), balanced
    /// parentheses (BP), and type bits (TY) index structures.
    ///
    /// The newline index for line/column lookup is built lazily on first
    /// call to `to_line_column()` or `to_offset()`.
    ///
    /// # Errors
    ///
    /// Returns [`YamlError::InputTooLarge`] for inputs over `u32::MAX` bytes
    /// (just under 4 GiB): the semi-index stores text positions as `u32`
    /// (#188). Other variants report malformed YAML.
    pub fn build(yaml: &[u8]) -> Result<Self, YamlError> {
        Self::from_semi_index(yaml, build_semi_index(yaml)?)
    }

    /// [`build`](Self::build) for the YAML input `succinctly yq` reads: a run of leading `---`
    /// markers (with only comments and blank lines between them) is one document, as in yq, whose
    /// header slurp sets every leading marker aside (#6349). The YAML spec reads `---` / `---` /
    /// `x` as a null document and then `x`, which is what [`build`](Self::build) keeps.
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    pub fn build_yq(yaml: &[u8]) -> Result<Self, YamlError> {
        let mut index = Self::from_semi_index(yaml, build_semi_index_yq(yaml)?)?;
        index.yq_numbers = true;
        index.foot_a_null_documents_comments(yaml);
        Ok(index)
    }

    /// [`build_yq`](Self::build_yq) without double-quoted escape or control-character validation,
    /// for `yq-locate` (#1759, #8801, #8804) so diagnostic offset lookup still succeeds on files
    /// `succinctly yq` rejects.
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    #[doc(hidden)]
    pub fn build_yq_lossy_escapes(yaml: &[u8]) -> Result<Self, YamlError> {
        let mut index = Self::from_semi_index(yaml, build_semi_index_yq_lossy_escapes(yaml)?)?;
        index.yq_numbers = true;
        index.foot_a_null_documents_comments(yaml);
        Ok(index)
    }

    /// [`build_yq`](Self::build_yq) checking disallowed control characters from byte 0 rather than
    /// skipping a slurped header (#8804): used for later `--eval-all` files and
    /// `--header-preprocess=false` comment-only inputs that keep header-model formatting.
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    #[doc(hidden)]
    pub fn build_yq_controls_no_head(yaml: &[u8]) -> Result<Self, YamlError> {
        let mut index = Self::from_semi_index(yaml, build_semi_index_yq_controls_no_head(yaml)?)?;
        index.yq_numbers = true;
        index.foot_a_null_documents_comments(yaml);
        Ok(index)
    }

    /// [`build_yq`](Self::build_yq) (or [`build_yq_after_bom`](Self::build_yq_after_bom) when
    /// `after_bom` is `true`) without rejecting disallowed control characters (#8804): used for
    /// transcoded non-YAML input formats (`-p props`, `-p xml`, `-p csv`/`-p tsv`, `-p ini`,
    /// `-p toml`) where `yq` accepts control bytes inside decoded comments or scalars.
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    #[doc(hidden)]
    pub fn build_yq_allow_controls(yaml: &[u8], after_bom: bool) -> Result<Self, YamlError> {
        let mut index =
            Self::from_semi_index(yaml, build_semi_index_yq_allow_controls(yaml, after_bom)?)?;
        index.yq_numbers = true;
        if after_bom {
            let _ = index.yq_header.set((0, false));
            let _ = index.yq_preamble.set((0, 0));
            index.after_bom = true;
        }
        index.foot_a_null_documents_comments(yaml);
        Ok(index)
    }

    /// #8682, #8751, #8790: a textless null or tag-only document (a lone `&a`, `!!null`, `!foo`,
    /// or a `---` behind a `%TAG`, BOM, or `--header-preprocess=false`) keeps the comments below
    /// it that yq did not set aside with the header as its *foot* comment, as go-yaml reads them,
    /// where the parse here records them as its head.
    fn foot_a_null_documents_comments(&mut self, yaml: &[u8]) {
        if self.comments.is_empty() {
            return;
        }
        let cut_at_marker = self.after_bom;
        let mut next_doc = self.bp().first_child(0);
        while let Some(doc_bp) = next_doc {
            next_doc = self.bp().next_sibling(doc_bp);
            if self.empty_document_end(doc_bp) == Some(EmptyDocument::MadeUp) {
                // #8790: after a BOM, a comment-only input has no header and no document content,
                // so yq discards its comments completely (`BOM + "# only\n"` with `.a = 1` prints
                // `a: 1\n`, not `# only\na: 1\n`).
                if self.after_bom {
                    self.comments.remove(&doc_bp);
                }
                continue;
            }
            let Some(existing) = self.comments.get(&doc_bp) else {
                continue;
            };
            if existing.head.is_empty() && existing.foot.is_empty() {
                continue;
            }
            if !YamlCursor::new(self, yaml, doc_bp).is_null_without_text() {
                continue;
            }
            let prop_start = self.property_start(doc_bp);
            // Non-first documents without properties (e.g. a bare `---` between documents) keep
            // the parser's own boundary placement (#5053).
            if doc_bp != FIRST_DOCUMENT_BP && prop_start.is_none() {
                continue;
            }
            let header_end = if doc_bp == FIRST_DOCUMENT_BP {
                YamlCursor::new(self, yaml, doc_bp).header_end()
            } else {
                0
            };
            let Some(comments) = self.comments.get_mut(&doc_bp) else {
                continue;
            };
            // #8790: on a trailing non-first textless document with properties
            // (`a: 1\n---\n# h\n!foo\n# c`), comments before the property are not part of its
            // foot. When another document follows (`a: 1\n---\n# h\n!foo\n# c\n---\nb: 2`), yq
            // keeps the block before the property on that document's foot (`h\nc`).
            let moved = if doc_bp == FIRST_DOCUMENT_BP {
                let after_header = comments
                    .head
                    .partition_point(|&(start, _)| (start as usize) < header_end);
                if let Some(prop) = prop_start {
                    let at_prop = after_header
                        + comments.head[after_header..]
                            .partition_point(|&(start, _)| (start as usize) < prop);
                    let below = comments.head.split_off(at_prop);
                    // Comments directly above the property with no intervening blank line belong
                    // with the property (dropped if comments follow it, moved to foot otherwise);
                    // earlier blocks separated by a blank line stay on the document head (#8790).
                    let mut adj_start = comments.head.len();
                    let mut next_start = prop;
                    while adj_start > after_header
                        && !super::light::blank_line_between_head_lines(
                            yaml,
                            comments.head[adj_start - 1].1 as usize,
                            next_start,
                            cut_at_marker,
                        )
                    {
                        next_start = comments.head[adj_start - 1].0 as usize;
                        adj_start -= 1;
                    }
                    let adjacent = comments.head.split_off(adj_start);
                    if !below.is_empty() {
                        below
                    } else {
                        adjacent
                    }
                } else if let Some(marker) = Self::first_marker_line_start_from(yaml, header_end) {
                    let at_marker = after_header
                        + comments.head[after_header..]
                            .partition_point(|&(start, _)| (start as usize) < marker);
                    let below = comments.head.split_off(at_marker);
                    let above = comments.head.split_off(after_header);
                    if !below.is_empty() {
                        below
                    } else {
                        above
                    }
                } else {
                    comments.head.split_off(after_header)
                }
            } else {
                let prop = prop_start.unwrap_or(0);
                if next_doc.is_none() {
                    // Only discard comments above the property when at least one comment follows
                    // it (`a: 1\n---\n# h\n!foo\n# c` keeps `# c`; `a: 1\n---\n# c\n!!null` keeps
                    // `# c`, matching yq v4.53.3, #8788).
                    let has_below = comments
                        .foot
                        .iter()
                        .chain(comments.head.iter())
                        .any(|&(start, end)| start < end && (start as usize) >= prop);
                    if has_below {
                        comments.foot.retain(|&(start, _)| (start as usize) >= prop);
                        let first_real = comments
                            .foot
                            .iter()
                            .position(|&(start, end)| start < end)
                            .unwrap_or(comments.foot.len());
                        if first_real > 0 {
                            comments.foot.drain(..first_real);
                        }
                        let at_prop = comments
                            .head
                            .partition_point(|&(start, _)| (start as usize) < prop);
                        let moved = comments.head.split_off(at_prop);
                        comments.head.clear();
                        moved
                    } else {
                        core::mem::take(&mut comments.head)
                    }
                } else {
                    core::mem::take(&mut comments.head)
                }
            };
            if !moved.is_empty() {
                // Preserve blank lines between moved blocks using the same empty-range sentinel
                // `(start, start)` that `Parser::mark_blank_runs_in_pending` uses (#5052, #8682,
                // #8790).
                let mut foot = Vec::with_capacity(moved.len() * 2 + comments.foot.len());
                let mut prev_end: Option<usize> = None;
                for (start, end) in moved {
                    if prev_end.is_some_and(|pe| {
                        super::light::blank_line_between_head_lines(
                            yaml,
                            pe,
                            start as usize,
                            cut_at_marker,
                        )
                    }) {
                        foot.push((start, start));
                    }
                    foot.push((start, end));
                    prev_end = Some(end as usize);
                }
                if let (Some(pe), Some(&(first_start, first_end))) =
                    (prev_end, comments.foot.first())
                {
                    if first_start < first_end
                        && super::light::blank_line_between_head_lines(
                            yaml,
                            pe,
                            first_start as usize,
                            cut_at_marker,
                        )
                    {
                        foot.push((first_start, first_start));
                    }
                }
                foot.append(&mut comments.foot);
                comments.foot = foot;
            }
        }
    }

    /// Byte offset of the first column-0 `---` document-start line at or after `at`, skipping
    /// blank lines, `#` comments, and `%` directive lines (#8790).
    fn first_marker_line_start_from(yaml: &[u8], mut at: usize) -> Option<usize> {
        while at < yaml.len() {
            let mut line_end = at;
            while line_end < yaml.len() && !matches!(yaml[line_end], b'\n' | b'\r') {
                line_end += 1;
            }
            let line = &yaml[at..line_end];
            let indent = line
                .iter()
                .position(|&b| !matches!(b, b' ' | b'\t'))
                .unwrap_or(line.len());
            let rest = &line[indent..];
            if !rest.is_empty() && !matches!(rest[0], b'#' | b'%') {
                let is_doc_start = indent == 0
                    && rest.starts_with(b"---")
                    && matches!(rest.get(3), None | Some(b' ' | b'\t' | b'\r' | b'\n'));
                return is_doc_start.then_some(at);
            }
            if line_end >= yaml.len() {
                break;
            }
            at = if yaml[line_end] == b'\r' && yaml.get(line_end + 1) == Some(&b'\n') {
                line_end + 2
            } else {
                line_end + 1
            };
        }
        None
    }

    /// [`build_yq`](Self::build_yq) for YAML text whose UTF-8 byte-order mark the caller dropped
    /// (#5357). yq's header slurp looks for its leading lines at the first byte of the input, and
    /// a mark is not one of them, so a BOM-prefixed input has no header: yq decodes the whole text
    /// as an ordinary stream, and the first document's explicit `---` (and any comment or blank
    /// line ahead of the first content) is read, not set aside and re-emitted. The parse is
    /// [`build_yq`](Self::build_yq)'s without its head: `---` / `---` / `x` is a null document and
    /// then `x`, and the header is measured as empty.
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build).
    pub fn build_yq_after_bom(yaml: &[u8]) -> Result<Self, YamlError> {
        let mut index = Self::from_semi_index(yaml, build_semi_index_yq_no_head(yaml)?)?;
        index.yq_numbers = true;
        // A fresh cell, so this cannot already be set.
        let _ = index.yq_header.set((0, false));
        // No slurped lines to leave out of `line` and `column`: yq counts every line of the text (#6762).
        let _ = index.yq_preamble.set((0, 0));
        index.after_bom = true;
        index.foot_a_null_documents_comments(yaml);
        Ok(index)
    }

    /// [`build`](Self::build) for input the caller already knows is JSON,
    /// pairing the parse with [`mark_json_sourced`](Self::mark_json_sourced)
    /// so the two can never drift apart (#2279).
    ///
    /// Prefer this over `build` + `mark_json_sourced`: the grammar rules
    /// real yq enforces for `-p json` (flow-sequence delimiters
    /// `[1,]`/`[,1]`/`[1,,2]` (#2279); scalar grammar at every value
    /// position, `True`/`.5`/`+1`/a bare `- 1`/`a: 1` (#2778); flow-mapping
    /// token-*pairing*, not stricter delimiters -- `{"a":1 "b":2}`,
    /// `{,}`, `{"a" 1}` (#2777)) can only be applied while parsing, so a
    /// caller that marks the index afterwards has already accepted the
    /// malformed input. See `Parser::json_strict` for the exact scope of
    /// each.
    ///
    /// YAML text *around* the value is still accepted: `[1] # c`,
    /// `---\n[1]`, a `...` line or a `%` directive builds an index here,
    /// where yq fails. A caller reading a whole input has to refuse those
    /// itself, as `succinctly yq` does (#9134).
    ///
    /// # Errors
    ///
    /// As [`build`](Self::build), plus the JSON delimiter and scalar-grammar
    /// violations above, which that function accepts.
    pub fn build_json_sourced(yaml: &[u8]) -> Result<Self, YamlError> {
        let mut index = Self::from_semi_index(yaml, build_semi_index_json_strict(yaml)?)?;
        index.mark_json_sourced();
        Ok(index)
    }

    fn from_semi_index(yaml: &[u8], semi: SemiIndex) -> Result<Self, YamlError> {
        let ib_len = yaml.len();
        let ib_rank = build_ib_rank(&semi.ib);
        let containers_rank = build_containers_rank(&semi.containers);

        // #1353: `semi.bp_to_anchor` is populated directly by the parser,
        // one entry per `&name` declaration -- not derived from `semi.anchors`
        // (name → position, last-wins) by inversion, which would silently
        // drop every declaration but the final one when a name is redefined.

        // Convert bp_to_text to compact storage when positions are monotonic
        let open_positions = OpenPositions::build(&semi.bp_to_text, ib_len);

        let index = Self {
            ib: semi.ib,
            ib_len,
            ib_rank,
            bp: BalancedParens::new_with_cspoppy(semi.bp, semi.bp_len),
            ty: semi.ty,
            ty_len: semi.ty_len,
            open_positions,
            bp_to_text_end: EndPositions::build(&semi.bp_to_text_end, ib_len),
            containers: semi.containers,
            containers_rank,
            anchors: semi.anchors,
            bp_to_anchor: semi.bp_to_anchor,
            aliases: semi.aliases,
            tags: semi.tags,
            property_starts: semi.property_starts,
            empty_documents: semi.empty_documents,
            unicode_block_scalars: semi.unicode_block_scalars,
            has_standalone_comments: semi
                .comments
                .values()
                .any(|c| !c.head.is_empty() || !c.foot.is_empty()),
            has_line_comments: semi.comments.values().any(|c| !c.line.is_empty()),
            comments: semi.comments,
            first_doc_head_glue: semi.first_doc_head_glue,
            first_doc_foot_glue: semi.first_doc_foot_glue,
            lines: OnceCell::new(),
            presentation_blocks: OnceCell::new(),
            canonicalize_numbers: false,
            yq_numbers: false,
            style_less: false,
            header_doc_markers: true,
            merge_rendering_aliases_only: false,
            owned_merges_aliases_only: false,
            synthesized_empty: false,
            rewritten: false,
            after_bom: false,
            read_without_header: false,
            slurped_header: false,
            yq_header: OnceCell::new(),
            text_is_ascii: OnceCell::new(),
            may_have_merge_keys: OnceCell::new(),
            may_have_long_key: OnceCell::new(),
            may_hold_bad_int: OnceCell::new(),
            may_hold_bare_text: OnceCell::new(),
            document_starts: OnceCell::new(),
            yq_preamble: OnceCell::new(),
            unicode_break_ends: OnceCell::new(),
        };
        index.validate_alias_acyclicity()?;
        Ok(index)
    }
}

impl<W: AsRef<[u64]>> YamlIndex<W> {
    /// Create a YAML index from pre-existing IB, BP, TY, and bp_to_text data.
    ///
    /// This is useful for loading serialized index data.
    #[allow(clippy::too_many_arguments)] // STYLE-0004: constructor threads each index array; a builder would hide the 1:1 field mapping
    pub fn from_parts(
        ib: W,
        ib_len: usize,
        bp: W,
        bp_len: usize,
        ty: W,
        ty_len: usize,
        bp_to_text: Vec<u32>,
        bp_to_text_end: Vec<u32>,
        containers: W,
        anchors: BTreeMap<String, usize>,
        aliases: BTreeMap<usize, usize>,
        tags: BTreeMap<usize, String>,
    ) -> Self {
        let ib_rank = build_ib_rank(ib.as_ref());
        let containers_rank = build_containers_rank(containers.as_ref());

        // Build reverse anchor mapping. Derived from `anchors` (name →
        // position, last-wins) by inversion rather than #1353's per-
        // declaration tracking: this constructor takes a pre-built
        // `anchors` map with no per-declaration history left to recover,
        // and (like `comments` below) has no caller in this codebase
        // today to regress on a redefined-anchor input.
        let bp_to_anchor: BTreeMap<usize, String> = anchors
            .iter()
            .map(|(name, &bp_pos)| (bp_pos, name.clone()))
            .collect();

        // Convert bp_to_text to compact storage when positions are monotonic
        let open_positions = OpenPositions::build(&bp_to_text, ib_len);

        Self {
            ib,
            ib_len,
            ib_rank,
            bp: BalancedParens::from_words_with_cspoppy(bp, bp_len),
            ty,
            ty_len,
            open_positions,
            bp_to_text_end: EndPositions::build(&bp_to_text_end, ib_len),
            containers,
            containers_rank,
            anchors,
            bp_to_anchor,
            aliases,
            tags,
            // Like `comments`, a serialized index carries no property
            // offsets, so `line`/`column` fall back to the value's position.
            property_starts: BTreeMap::new(),
            // Like the property offsets: `line`/`column` fall back to the null's own position.
            empty_documents: BTreeMap::new(),
            // Like the property offsets, not serialized: a block scalar that holds NEL, LS or PS is
            // read as the byte reader reads it (#6369).
            unicode_block_scalars: Vec::new(),
            // `from_parts` predates comment tracking and has no caller
            // in this codebase today; a future caller that needs it can be
            // given an explicit parameter then.
            comments: BTreeMap::new(),
            first_doc_head_glue: None,
            first_doc_foot_glue: None,
            has_standalone_comments: false,
            has_line_comments: false,
            lines: OnceCell::new(),
            presentation_blocks: OnceCell::new(),
            canonicalize_numbers: false,
            yq_numbers: false,
            style_less: false,
            header_doc_markers: true,
            merge_rendering_aliases_only: false,
            owned_merges_aliases_only: false,
            synthesized_empty: false,
            rewritten: false,
            after_bom: false,
            read_without_header: false,
            slurped_header: false,
            yq_header: OnceCell::new(),
            text_is_ascii: OnceCell::new(),
            may_have_merge_keys: OnceCell::new(),
            may_have_long_key: OnceCell::new(),
            may_hold_bad_int: OnceCell::new(),
            may_hold_bare_text: OnceCell::new(),
            document_starts: OnceCell::new(),
            yq_preamble: OnceCell::new(),
            unicode_break_ends: OnceCell::new(),
        }
    }

    /// Get the text byte offset for a BP position.
    ///
    /// The BP position must be at an open parenthesis (1-bit).
    /// Returns `None` if the position is invalid.
    #[inline]
    pub fn bp_to_text_pos(&self, bp_pos: usize) -> Option<usize> {
        // We need the index of this open in bp_to_text
        // That's the count of 1-bits in BP before bp_pos (inclusive)
        // which is rank1(bp_pos + 1) - 1 if the bit at bp_pos is 1
        // Actually it's simpler: rank1(bp_pos) gives count before,
        // so the index is rank1(bp_pos) if the bit is 1
        let open_idx = self.bp.rank1(bp_pos);
        self.open_positions.get(open_idx).map(|pos| pos as usize)
    }

    /// Get the text end byte offset for a BP position.
    ///
    /// For scalars, returns the end position. For nodes the parser recorded no end for
    /// — containers, nulls, sequence-item wrappers — the result depends on the storage
    /// variant: `None`, or an *earlier* node's end. Never a later node's, so
    /// `end > bp_to_text_pos(bp_pos)` is a sound test for "this node has an extent of its
    /// own" (see the `EndPositions::get` contract in `yaml::end_positions`, and #332).
    #[inline]
    pub fn bp_to_text_end_pos(&self, bp_pos: usize) -> Option<usize> {
        let open_idx = self.bp.rank1(bp_pos);
        self.bp_to_text_end.get(open_idx)
    }

    /// Compute the open index for a BP position (rank1).
    ///
    /// This is the index into the open_positions and end_positions arrays.
    /// Use with `text_pos_by_open_idx` and `text_end_pos_by_open_idx` to
    /// avoid redundant rank1 computation when both positions are needed.
    #[inline]
    pub fn bp_to_open_idx(&self, bp_pos: usize) -> usize {
        self.bp.rank1(bp_pos)
    }

    /// Get the text byte offset given a precomputed open index.
    #[inline]
    pub fn text_pos_by_open_idx(&self, open_idx: usize) -> Option<usize> {
        self.open_positions.get(open_idx).map(|pos| pos as usize)
    }

    /// Get the text end byte offset given a precomputed open index.
    #[inline]
    pub fn text_end_pos_by_open_idx(&self, open_idx: usize) -> Option<usize> {
        self.bp_to_text_end.get(open_idx)
    }

    /// Marks this index's text as JSON-sourced (#996) -- see the private
    /// `canonicalize_numbers` field's own doc comment for what this
    /// changes. Callers building an index over JSON bytes (JSON is a
    /// syntactic subset of YAML's flow grammar, so `YamlIndex::build`
    /// parses it fine) call this once, right after `build`, before
    /// streaming through any [`YamlCursor`] derived from it.
    pub fn mark_json_sourced(&mut self) {
        self.canonicalize_numbers = true;
    }

    /// Marks this index's text as a transcode of a format whose nodes have no style (#7031): the
    /// YAML text `-p props` reads a properties file as. yq's properties decoder makes every value a
    /// style-less node, so its encoder picks the quoting at print time, where the text records the
    /// quoting the transcode chose (`a: "1"`). The `style` builtin then reads `""` and a write keeps
    /// no style, so it prints its result as yq's encoder would; the text's quoting still decides
    /// each scalar's tag. Call once right after `build`.
    pub fn mark_style_less(&mut self) {
        self.style_less = true;
    }

    /// Whether [`Self::mark_style_less`] was called on this index.
    #[inline]
    pub(crate) fn style_less(&self) -> bool {
        self.style_less
    }

    /// Whether [`Self::mark_json_sourced`] was called on this index.
    #[doc(hidden)]
    #[inline]
    pub fn is_json_sourced(&self) -> bool {
        self.canonicalize_numbers
    }

    /// Whether [`Self::mark_json_sourced`] was called on this index.
    #[inline]
    pub(crate) fn canonicalize_numbers(&self) -> bool {
        self.canonicalize_numbers
    }

    /// Whether one of the `build_yq*` constructors built this index (see the field).
    #[inline]
    pub(crate) fn yq_numbers(&self) -> bool {
        self.yq_numbers
    }

    /// Drop the `---` lines from the verbatim header the first document
    /// re-emits (#2795) -- real yq's `-N`. Like [`Self::mark_json_sourced`],
    /// call once right after `build`, before streaming through any cursor.
    pub fn suppress_header_doc_markers(&mut self) {
        self.header_doc_markers = false;
    }

    /// Make a mapping's rendering (`-o json`, `tojson`, a value nested in another) expand only the
    /// `<<` sources spelled as an alias, as real yq's does (#4987): an inline mapping, an anchored
    /// inline mapping and `{q: *a}` contribute nothing to it, while a lookup (`.item.q`) and an
    /// iteration (`.[]`) still see their keys. This is `succinctly yq`'s rule; `succinctly jq`
    /// has no reference that drops them, so call this once right after `build`, from the yq
    /// runner only, before streaming through any cursor.
    pub fn render_merges_through_aliases_only(&mut self) {
        self.merge_rendering_aliases_only = true;
    }

    /// Drops inline `<<` sources in materialized `from_yaml` / `env()` values too (#9237).
    pub(crate) fn drop_inline_merges_in_owned(&mut self) {
        self.merge_rendering_aliases_only = true;
        self.owned_merges_aliases_only = true;
    }

    /// Marks the text as the empty document the CLI makes up for an input that held none (#5008): the line break it
    /// reads from is not a blank line of the input, which a write would otherwise print above its result.
    pub fn mark_synthesized_empty(&mut self) {
        self.synthesized_empty = true;
    }

    /// Marks the text as a value the run wrote out to read again (#10034): a string a filter made can
    /// stand in it plain, so a plain date in it need not be one of the input.
    pub fn mark_rewritten(&mut self) {
        self.rewritten = true;
    }

    /// Whether [`Self::mark_rewritten`] was called.
    #[inline]
    pub(crate) fn rewritten(&self) -> bool {
        self.rewritten
    }

    /// Records that the text was read as yq reads a YAML input whose leading header it
    /// preprocesses (`--header-preprocess`), which a `line` number depends on (#8615). A front
    /// matter is such an input too. Not for a text read after a byte-order mark, for a front
    /// matter that followed one, or for a transcoded input.
    pub fn mark_slurped_header(&mut self) {
        self.slurped_header = true;
    }

    /// Whether [`Self::mark_slurped_header`] was called on this index.
    #[inline]
    pub(crate) fn slurped_header(&self) -> bool {
        self.slurped_header
    }

    /// Whether the text was built by [`Self::build_yq_after_bom`].
    #[inline]
    pub fn after_bom(&self) -> bool {
        self.after_bom
    }

    /// Records that yq reads this text with no header to set aside, as it reads every file after
    /// the first of an `--eval-all` run (#8154), a front matter after a byte-order mark and any
    /// input under `--header-preprocess=false` (#8665), for `line` and `column` alone (#8618): they count
    /// every line of the text, as after a byte-order mark ([`Self::build_yq_after_bom`]), where the
    /// parse and the printing stay [`Self::build_yq`]'s. Call once right after building, before any
    /// cursor reads a position.
    pub fn mark_read_without_header(&mut self) {
        // A position read before this would have measured the preamble already; a text read after
        // a byte-order mark has it at `(0, 0)` from the start.
        let fresh = self.yq_preamble.set((0, 0)).is_ok();
        debug_assert!(
            fresh || self.yq_preamble.get() == Some(&(0, 0)),
            "mark_read_without_header after a position was read"
        );
        self.read_without_header = true;
    }

    /// Whether yq sets a header aside from the front of this text, which a `line` number depends
    /// on: not after a byte-order mark, nor in a text [`Self::mark_read_without_header`] marks.
    #[inline]
    pub(crate) fn yq_reads_header(&self) -> bool {
        !self.after_bom && !self.read_without_header
    }

    /// Whether [`Self::mark_synthesized_empty`] was called.
    #[inline]
    pub fn synthesized_empty(&self) -> bool {
        self.synthesized_empty
    }

    /// Whether [`Self::render_merges_through_aliases_only`] was called.
    #[inline]
    pub(crate) fn merge_rendering_aliases_only(&self) -> bool {
        self.merge_rendering_aliases_only
    }

    /// Whether [`Self::suppress_header_doc_markers`] was *not* called.
    #[inline]
    pub(crate) fn header_doc_markers(&self) -> bool {
        self.header_doc_markers
    }

    /// Whether any node carries a standalone head/foot comment (#2795).
    #[inline]
    pub(crate) fn has_standalone_comments(&self) -> bool {
        self.has_standalone_comments
    }

    /// `measure(text)` once, cached: the first document's verbatim header
    /// (#2795). `(0, false)` for a JSON-sourced index, which has none --
    /// real yq only preprocesses a header for its YAML decoder.
    #[inline]
    pub(crate) fn yq_header(&self, measure: impl FnOnce() -> (usize, bool)) -> (usize, bool) {
        if self.canonicalize_numbers {
            return (0, false);
        }
        *self.yq_header.get_or_init(measure)
    }

    /// Get a reference to the interest bits words.
    #[inline]
    pub fn ib(&self) -> &[u64] {
        self.ib.as_ref()
    }

    /// Get the number of valid bits in IB.
    #[inline]
    pub fn ib_len(&self) -> usize {
        self.ib_len
    }

    /// Get a reference to the balanced parentheses.
    #[inline]
    pub fn bp(&self) -> &BalancedParens<W, WithCsPoppy> {
        &self.bp
    }

    /// Get a reference to the type bits.
    #[inline]
    pub fn ty(&self) -> &[u64] {
        self.ty.as_ref()
    }

    /// Get the number of valid bits in TY.
    #[inline]
    pub fn ty_len(&self) -> usize {
        self.ty_len
    }

    /// Create a cursor at the root of the YAML document.
    #[inline]
    pub fn root<'a>(&'a self, text: &'a [u8]) -> YamlCursor<'a, W> {
        YamlCursor::new(self, text, 0)
    }

    /// Check if the container at the given TY index is a sequence.
    ///
    /// Returns `true` for sequence, `false` for mapping.
    #[inline]
    pub fn is_sequence_at(&self, ty_idx: usize) -> bool {
        if ty_idx >= self.ty_len {
            return false;
        }
        let word_idx = ty_idx / 64;
        let bit_idx = ty_idx % 64;
        let ty_words = self.ty.as_ref();
        if word_idx < ty_words.len() {
            (ty_words[word_idx] >> bit_idx) & 1 == 1
        } else {
            false
        }
    }

    /// Check if the container at the given BP position is a sequence.
    ///
    /// This converts the BP position to a TY index and checks the type bit.
    /// Only valid for BP positions that are container opens (1-bits).
    ///
    /// Returns `true` for sequence, `false` for mapping.
    #[inline]
    pub fn is_sequence_at_bp(&self, bp_pos: usize) -> bool {
        // The TY index equals the number of container opens before this position.
        // Use the containers bitvector to count how many BP opens before bp_pos
        // actually have TY entries (are mappings or sequences).
        let ty_idx = self.count_containers_before(bp_pos);
        self.is_sequence_at(ty_idx)
    }

    /// Check if a BP position is a container (has a TY entry).
    ///
    /// Containers are mappings and sequences. Other BP nodes (scalars, sequence items)
    /// don't have TY entries.
    #[inline]
    pub fn is_container(&self, bp_pos: usize) -> bool {
        let word_idx = bp_pos / 64;
        let bit_idx = bp_pos % 64;
        let container_words = self.containers.as_ref();
        if word_idx < container_words.len() {
            (container_words[word_idx] >> bit_idx) & 1 == 1
        } else {
            false
        }
    }

    /// Count containers at BP positions 0..bp_pos.
    ///
    /// This gives the TY index for a BP position that is a container.
    /// Uses a cumulative popcount index for O(1) lookup.
    #[inline]
    pub fn count_containers_before(&self, bp_pos: usize) -> usize {
        let container_words = self.containers.as_ref();
        if container_words.is_empty() {
            return 0;
        }

        let word_idx = bp_pos / 64;
        let bit_idx = bp_pos % 64;

        // Use cumulative rank for full words (single array lookup)
        let mut count = self.containers_rank[word_idx.min(container_words.len())] as usize;

        // Add partial word bits
        if word_idx < container_words.len() && bit_idx > 0 {
            let mask = (1u64 << bit_idx) - 1;
            count += (container_words[word_idx] & mask).count_ones() as usize;
        }

        count
    }

    /// Check if a BP position corresponds to an alias.
    #[inline]
    pub fn is_alias(&self, bp_pos: usize) -> bool {
        self.aliases.contains_key(&bp_pos)
    }

    /// Whether this document has any alias (`*name`) references at all.
    ///
    /// Used to skip alias-sensitive post-processing entirely for the
    /// overwhelmingly common case of a document with no aliases (#711).
    #[inline]
    pub fn has_aliases(&self) -> bool {
        !self.aliases.is_empty()
    }

    /// Check if a BP position is a sequence item wrapper.
    ///
    /// Sequence items have BP open/close but no TY entry.
    /// They are wrapper nodes around the item's content.
    /// Derives this from text (starts with `- `) rather than storing a bitvector.
    ///
    /// Unlike [`YamlCursor::value`] this does *not* discriminate a childless wrapper from
    /// a plain scalar that merely begins `- ` (see #332). It does not need to: the only
    /// caller, `locate::path_to_bp`, asks about a node's *ancestors*, and such a scalar is
    /// always a BP leaf — a flow scalar is opened and closed with nothing pushed in
    /// between. Adding the end-position lookup here would be unreachable code paid for on
    /// every ancestor of every backwards walk.
    #[inline]
    pub fn is_seq_item(&self, text: &[u8], bp_pos: usize) -> bool {
        // Fast path: containers (mappings/sequences) are never seq_items
        if self.is_container(bp_pos) {
            return false;
        }

        // Get text position for this BP node
        let Some(text_pos) = self.bp_to_text_pos(bp_pos) else {
            return false;
        };

        starts_seq_entry(text, text_pos)
    }

    /// Debug helper to get open position for a given open index.
    #[cfg(test)]
    pub fn debug_open_position_at(&self, open_idx: usize) -> Option<u32> {
        self.open_positions.get(open_idx)
    }

    /// Get a reference to the OpenPositions structure.
    ///
    /// This maps BP open index to text byte offset using memory-efficient
    /// Advance Index encoding when positions are monotonic.
    #[inline]
    pub fn open_positions(&self) -> &OpenPositions {
        &self.open_positions
    }

    /// Find the BP position for the deepest node starting at a given text position.
    ///
    /// Uses the Advance Index to find the last open_idx with matching text position,
    /// then O(1) select1 to convert to BP position.
    /// Returns None if no match found.
    pub fn find_bp_at_text_pos(&self, text_pos: usize) -> Option<usize> {
        if self.open_positions.is_empty() {
            return None;
        }

        // Use AdvancePositions reverse lookup to find the last open at this position
        let last_open_idx = self.open_positions.find_last_open_at_text_pos(text_pos)?;

        // Convert open_idx to bp_pos using O(1) select1
        // select1(k) returns the position of the k-th 1-bit (0-indexed)
        self.bp.select1(last_open_idx)
    }

    /// Get the target BP position for an alias at the given BP position.
    ///
    /// Returns `None` if the position is not an alias.
    #[inline]
    pub fn get_alias_target(&self, bp_pos: usize) -> Option<usize> {
        self.aliases.get(&bp_pos).copied()
    }

    /// Get the anchor name that an alias at the given BP position references.
    ///
    /// Returns `None` if the position is not an alias.
    /// This is equivalent to yq's `alias` function.
    #[inline]
    pub fn get_alias_anchor_name(&self, bp_pos: usize) -> Option<&str> {
        let target_bp_pos = *self.aliases.get(&bp_pos)?;
        self.anchor_name_of_target(target_bp_pos)
    }

    /// The name an alias to `target_bp_pos` is written with.
    ///
    /// A flow collection used as a mapping key is wrapped in a key node, and the
    /// `&name` is recorded on that wrapper while an alias points at the
    /// collection, which opens just after it (#8684).
    fn anchor_name_of_target(&self, target_bp_pos: usize) -> Option<&str> {
        self.bp_to_anchor
            .get(&target_bp_pos)
            .or_else(|| self.bp_to_anchor.get(&target_bp_pos.checked_sub(1)?))
            .map(alloc::string::String::as_str)
    }

    /// Get the BP position of an anchor by name.
    ///
    /// Returns `None` if the anchor is not defined.
    #[inline]
    pub fn get_anchor_bp_pos(&self, anchor_name: &str) -> Option<usize> {
        self.anchors.get(anchor_name).copied()
    }

    /// Whether the document defines any YAML anchors (`&name`).
    #[inline]
    pub fn has_anchors(&self) -> bool {
        !self.bp_to_anchor.is_empty()
    }

    /// Get the anchor name for a BP position.
    ///
    /// Returns `None` if the position does not have an anchor.
    #[inline]
    pub fn get_anchor_name(&self, bp_pos: usize) -> Option<&str> {
        self.bp_to_anchor
            .get(&bp_pos)
            .map(alloc::string::String::as_str)
    }

    /// Whether an alias lies strictly between two BP positions: one inside the node that opens at
    /// `open` and closes at `close`.
    pub(crate) fn has_alias_between(&self, open: usize, close: usize) -> bool {
        open < close && self.aliases.range(open + 1..close).next().is_some()
    }

    /// How many BP positions the text would take with every alias written out as a copy of its
    /// node, which is what converting it to owned values builds (#9321). Nodes that each name the
    /// last one twice double it per level, so a short text can stand for more than fits in memory.
    ///
    /// An alias's target closes before the alias (a build rejects a cycle), so in text order the
    /// targets inside a target are always sized first.
    pub fn expanded_len(&self) -> usize {
        let mut sizes: BTreeMap<usize, usize> = BTreeMap::new();
        let mut total = self.bp.len();
        for &target in self.aliases.values() {
            let size = sizes.get(&target).copied().unwrap_or_else(|| {
                let close = self.bp.find_close(target).unwrap_or(target);
                let own = close - target + 1;
                let size = self
                    .aliases
                    .range(target..=close)
                    .filter_map(|(_, inner)| sizes.get(inner))
                    .fold(own, |sum, &inner| sum.saturating_add(inner));
                sizes.insert(target, size);
                size
            });
            total = total.saturating_add(size);
        }
        total
    }

    /// [`Self::anchor_names_between`] with each anchored node's BP position.
    pub(crate) fn anchors_between(
        &self,
        open: usize,
        close: usize,
    ) -> impl Iterator<Item = (usize, &str)> + '_ {
        self.bp_to_anchor
            .range(open..=close)
            .map(|(&bp_pos, name)| (bp_pos, name.as_str()))
    }

    /// The anchor names on nodes whose BP positions lie in `open..=close`.
    pub(crate) fn anchor_names_between(
        &self,
        open: usize,
        close: usize,
    ) -> impl Iterator<Item = &str> + '_ {
        self.bp_to_anchor
            .range(open..=close)
            .map(|(_, name)| name.as_str())
    }

    /// Get the explicit source tag for a BP position (`"!!str"`, `"!custom"`,
    /// `"!<tag:example.com,2000:foo>"`, etc.).
    ///
    /// Returns `None` if the node has no explicit tag. Distinct from
    /// [`YamlCursor::tag`](super::light::YamlCursor::tag), which returns an
    /// *inferred* type label derived from the value's shape rather than the
    /// source text.
    #[inline]
    pub fn get_tag(&self, bp_pos: usize) -> Option<&str> {
        self.tags.get(&bp_pos).map(alloc::string::String::as_str)
    }

    /// Byte offset of the first `&anchor`/`!tag` token of the node at
    /// `bp_pos`, or `None` when it carries no property (#2712).
    ///
    /// This is where yq reports a property-bearing node: its `line` and
    /// `column` are the property's, not the value's (`b: &anc [1,2]` is
    /// column 4, the `&`, where [`Self::bp_to_text_pos`] answers 9).
    #[inline]
    pub fn property_start(&self, bp_pos: usize) -> Option<usize> {
        self.property_starts.get(&bp_pos).copied()
    }

    /// Where yq places the empty document whose null is at `bp_pos` (#8618), or `None` for any
    /// other node. The null itself sits at the end of the text, which is no place yq numbers.
    #[inline]
    pub(crate) fn empty_document_end(&self, bp_pos: usize) -> Option<EmptyDocument> {
        self.empty_documents.get(&bp_pos).copied()
    }

    /// Whether the block scalar whose `|` or `>` is at text offset `header_pos` holds a NEL, LS or
    /// PS, is ended by a line that begins with one (#6369), or has its header line ended by one
    /// (#6820). Its lines are then read with those as
    /// breaks, as go-yaml reads them. Free for a document with none: the list is empty.
    #[inline]
    pub(crate) fn block_scalar_holds_unicode_break(&self, header_pos: usize) -> bool {
        !self.unicode_block_scalars.is_empty()
            && self
                .unicode_block_scalars
                .binary_search(&header_pos)
                .is_ok()
    }

    /// Whether any node in the document carries an explicit tag.
    ///
    /// `false` is a proof that [`Self::get_tag`] answers `None` for every
    /// position, which lets a caller skip the work of locating a tag (a fresh
    /// value decode, for a cursor) on the overwhelmingly common untagged
    /// document (#3533).
    #[inline]
    #[must_use]
    pub fn has_explicit_tags(&self) -> bool {
        !self.tags.is_empty()
    }

    /// Whether any node carries an explicit `!!null` tag (including `%TAG` and verbatim forms).
    #[inline]
    #[must_use]
    pub fn has_explicit_null_tag(&self) -> bool {
        !self.tags.is_empty()
            && self
                .tags
                .values()
                .any(|t| t == "!!null" || t == "!<tag:yaml.org,2002:null>")
    }

    /// Whether any node carries an explicit `!!float` tag (including `%TAG` and verbatim forms).
    #[must_use]
    pub fn has_explicit_float_tag(&self) -> bool {
        self.tags
            .values()
            .any(|t| t == "!!float" || t == "!<tag:yaml.org,2002:float>")
    }

    /// Whether the document has a comment recorded anywhere (a line, head or foot comment),
    /// which lets a writer skip the scan for an element's comment in a comment-free document.
    #[inline]
    #[must_use]
    pub fn has_comments(&self) -> bool {
        !self.comments.is_empty()
    }

    /// Whether a node strictly inside the subtree that opens at `bp_pos` has a comment recorded (a
    /// line, head or foot comment), not counting the node's own: a range read of the comment table,
    /// whose keys are the nodes' open positions (#6986).
    #[must_use]
    pub fn has_comment_below(&self, bp_pos: usize) -> bool {
        self.bp()
            .find_close(bp_pos)
            .is_some_and(|close| self.comments.range(bp_pos + 1..close).next().is_some())
    }

    /// Whether any node carries a trailing same-line comment (#6737): `false` is a proof that no
    /// comment is written after a value on its line, so a writer may end a literal block on the
    /// value's last line. Settled when the index is built, so a caller may ask it for every scalar.
    #[inline]
    #[must_use]
    pub fn has_line_comments(&self) -> bool {
        self.has_line_comments
    }

    /// Get the raw trailing-comment byte range(s) for a BP position, if the
    /// node at that position has any same-line comment (issue #710).
    /// Usually zero or one entry; a mapping key can hold two (#1085) -- a
    /// comment floated onto it from an earlier anchor's deferred value, and
    /// the key's own genuine same-line comment, in source order.
    ///
    /// Each range starts at `#` and runs to end of line, exclusive of the
    /// line break — the caller slices it out of the original source text
    /// and strips the leading `#`/space at the point of use, mirroring how
    /// [`YamlCursor::style`](super::light::YamlCursor::style) reads from
    /// already-retained text rather than a stored string.
    #[inline]
    pub fn get_line_comments(&self, bp_pos: usize) -> &[(u32, u32)] {
        if !self.has_line_comments {
            return &[];
        }
        self.comments.get(&bp_pos).map_or(&[], |c| &c.line)
    }

    /// Get the standalone `#` comment lines directly above a BP position:
    /// its *head* comment (#798), one entry per line in source order.
    ///
    /// Ranges are raw, `#` included, like [`Self::get_line_comments`] --
    /// the caller strips a leading `"# "` at the point of use. A mapping
    /// entry's head lives on its *key* node; a sequence item's on the
    /// item's content node.
    #[inline]
    pub fn get_head_comments(&self, bp_pos: usize) -> &[(u32, u32)] {
        self.comments.get(&bp_pos).map_or(&[], |c| &c.head)
    }

    /// Index in [`Self::get_head_comments`] for `bp_pos` where the attached root block joins the
    /// detached document-head block(s) above it with no line break (#7089), if any.
    #[inline]
    pub(crate) fn head_comment_glue_at(&self, bp_pos: usize) -> Option<usize> {
        if bp_pos == FIRST_DOCUMENT_BP {
            self.first_doc_head_glue
        } else {
            None
        }
    }

    /// Index in [`Self::get_foot_comments`] for `bp_pos` where the scalar root's content foot joins
    /// the document node's foot above it with no line break (#7089), if any.
    #[inline]
    pub(crate) fn foot_comment_glue_at(&self, bp_pos: usize) -> Option<usize> {
        if bp_pos == FIRST_DOCUMENT_BP {
            self.first_doc_foot_glue
        } else {
            None
        }
    }

    /// Get the standalone `#` comment lines directly below a BP position:
    /// its *foot* comment (#798). See [`Self::get_head_comments`].
    #[inline]
    pub fn get_foot_comments(&self, bp_pos: usize) -> &[(u32, u32)] {
        self.comments.get(&bp_pos).map_or(&[], |c| &c.foot)
    }

    /// Resolve an alias at the given BP position to a cursor pointing to
    /// the anchored value.
    ///
    /// Returns `None` if:
    /// - The position is not an alias
    /// - The referenced anchor is not defined
    pub fn resolve_alias<'a>(&'a self, bp_pos: usize, text: &'a [u8]) -> Option<YamlCursor<'a, W>> {
        let target_bp_pos = self.aliases.get(&bp_pos)?;
        Some(YamlCursor::new(self, text, *target_bp_pos))
    }

    /// Test-only: repoint the alias at `alias_bp_pos` at `target_bp_pos`,
    /// bypassing every check the parser applies.
    ///
    /// `YamlIndex::build` can no longer produce an alias whose target is
    /// itself an alias -- `&anchor *alias` was the only spelling that did,
    /// and #1374 rejects it at parse time -- so the multi-hop and
    /// depth-ceiling paths of `YamlCursor::resolve_alias_chain` and
    /// `resolve_alias_target_cursor` (kept as defense in depth against
    /// exactly such a hand-built index) are reachable only through an index
    /// rewired like this. Pointing an alias at *itself* yields an unbounded
    /// chain in one node, which is how the ceiling tests reach
    /// `MAX_ALIAS_CHAIN_DEPTH` without building 65,537 nodes.
    #[cfg(test)]
    pub(crate) fn rewire_alias_target(&mut self, alias_bp_pos: usize, target_bp_pos: usize) {
        debug_assert!(
            self.aliases.contains_key(&alias_bp_pos),
            "not an alias node"
        );
        self.aliases.insert(alias_bp_pos, target_bp_pos);
    }

    /// Reject documents whose aliases would make an anchored value contain
    /// itself (issue #153: unbounded recursion when materializing).
    ///
    /// Aliases resolve at parse time against anchors defined earlier in the
    /// text, so alias edges only point backward. Any materialization cycle
    /// must therefore include at least one alias whose target node is an
    /// ancestor of (or equal to) the alias node in the BP tree; rejecting
    /// exactly those edges rejects exactly the cyclic documents.
    ///
    /// The reported anchor name comes from `bp_to_anchor` and may be empty if
    /// the anchor was redefined after the cycle-forming definition; the
    /// offset still pinpoints the offending alias.
    fn validate_alias_acyclicity(&self) -> Result<(), YamlError> {
        for (&alias_bp, &target_bp) in &self.aliases {
            // Ancestor test: target opens at-or-before the alias and closes
            // after it. A target on a close bit (degenerate empty anchored
            // value) can never be an ancestor, so `find_close` returning
            // `None` for it must not count as a cycle.
            let is_cycle = target_bp == alias_bp
                || (target_bp < alias_bp
                    && self.bp.is_open(target_bp)
                    && self
                        .bp
                        .find_close(target_bp)
                        .is_some_and(|close| close > alias_bp));
            if is_cycle {
                return Err(YamlError::AliasCycle {
                    offset: self.bp_to_text_pos(alias_bp).unwrap_or(0),
                    name: self
                        .anchor_name_of_target(target_bp)
                        .unwrap_or_default()
                        .into(),
                });
            }
        }
        Ok(())
    }

    /// Create a cursor at the given BP position.
    ///
    /// This is useful for navigating to a specific position in the index.
    #[inline]
    pub fn cursor_at<'a>(&'a self, bp_pos: usize, text: &'a [u8]) -> YamlCursor<'a, W> {
        YamlCursor::new(self, text, bp_pos)
    }

    /// Perform select1 with a hint for the starting word index.
    ///
    /// Uses exponential search (galloping) from the hint, which is optimal for
    /// sequential access patterns.
    #[inline]
    pub fn ib_select1_from(&self, k: usize, hint: usize) -> Option<usize> {
        let (result, _probes) = crate::util::gallop::select1_from(
            self.ib.as_ref(),
            &self.ib_rank,
            self.ib_len,
            k,
            hint,
        )?;
        #[cfg(feature = "select-stats")]
        crate::util::select_stats::record(
            crate::util::select_stats::Site::YamlIbSelectFrom,
            _probes,
        );
        Some(result)
    }

    /// Perform select1 on the IB using pure binary search.
    #[inline]
    pub fn ib_select1(&self, k: usize) -> Option<usize> {
        let words = self.ib.as_ref();
        if words.is_empty() {
            return None;
        }

        let k32 = k as u32;
        let n = words.len();

        // Binary search over all words
        let mut lo = 0usize;
        let mut hi = n;
        while lo < hi {
            let mid = lo + (hi - lo) / 2;
            if self.ib_rank[mid + 1] <= k32 {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }

        if lo >= n {
            return None;
        }

        let remaining = k - self.ib_rank[lo] as usize;
        let word = words[lo];
        let bit_pos = select_in_word(word, remaining as u32) as usize;
        let result = lo * 64 + bit_pos;

        if result < self.ib_len {
            Some(result)
        } else {
            None
        }
    }

    /// Perform rank1 on the IB (count 1-bits in [0, pos)).
    pub fn ib_rank1(&self, pos: usize) -> usize {
        if pos == 0 {
            return 0;
        }

        let words = self.ib.as_ref();
        let word_idx = pos / 64;
        let bit_idx = pos % 64;

        // Use cumulative rank for full words (single array lookup)
        let mut count = self.ib_rank[word_idx.min(words.len())] as usize;

        // Add partial word
        if word_idx < words.len() && bit_idx > 0 {
            let mask = (1u64 << bit_idx) - 1;
            count += (words[word_idx] & mask).count_ones() as usize;
        }

        count
    }

    /// Convert a byte offset to (line, column) using the line index.
    ///
    /// Lines and columns are 1-based to match common editor conventions.
    /// Returns (1, offset+1) if the text has no line terminators.
    ///
    /// The line index is built lazily on first call from `text`.
    ///
    /// # Example
    ///
    /// ```
    /// use succinctly::yaml::YamlIndex;
    ///
    /// let yaml = b"name: Alice\nage: 30";
    /// let index = YamlIndex::build(yaml).unwrap();
    ///
    /// // Position 0 is line 1, column 1
    /// assert_eq!(index.to_line_column(0, yaml), (1, 1));
    ///
    /// // Position 12 is line 2, column 1 (right after the newline)
    /// assert_eq!(index.to_line_column(12, yaml), (2, 1));
    /// ```
    #[inline]
    /// Whether `text`, this index's own, may hold presentation anywhere that a copied node carries
    /// and its value does not ([`crate::jq::presentation_src::may_hold_presentation`]): every
    /// 4 KB block of it is read, up to the first that may, and kept with the index, so
    /// every document of a `---` stream shares one reading. A large array copied out of a plain
    /// document asks this once instead of once per element.
    pub fn document_may_hold_presentation(&self, text: &[u8]) -> bool {
        let blocks = self.presentation_blocks(text);
        (0..blocks.states.len()).any(|block| blocks.marked(text, block))
    }

    /// The [`PresentationBlocks`] of `text`, this index's own.
    fn presentation_blocks(&self, text: &[u8]) -> &PresentationBlocks {
        self.presentation_blocks
            .get_or_init(|| PresentationBlocks::new(text))
    }

    /// Whether the window [`Self::may_hold_presentation`] reads for the node at `bp_pos` spans
    /// plain blocks only, found from its open index and the open index after its subtree, so that
    /// a node of a document whose presentation sits in a few blocks (a header comment) is passed
    /// without a text position. `false` where that cannot be told: the window is then read.
    ///
    /// The window starts at a line no earlier than the line of the node before, and ends at the
    /// next node after the subtree. Text positions do not decrease with the open index, so a
    /// node whose node before opens at or after a block's `after` starts its window past the
    /// block, and one whose next node after the subtree opens before the block's `beyond` ends
    /// its window before the block. Both bounds grow from block to block, so the first block the
    /// window may start before is the only one whose `beyond` has to be checked.
    fn reaches_no_presentation(&self, text: &[u8], bp_pos: usize) -> bool {
        let Some(reach) = self.presentation_reach(text) else {
            return false;
        };
        let open_idx = self.bp.rank1(bp_pos);
        if open_idx <= reach.first_placed {
            return false;
        }
        let first = reach.blocks.partition_point(|&(after, _)| after < open_idx);
        let Some(&(_, beyond)) = reach.blocks.get(first) else {
            return true;
        };
        self.bp
            .find_close(bp_pos)
            .is_some_and(|close| self.bp.rank1(close + 1) < beyond)
    }

    /// The [`PresentationReach`] of `text`, this index's own, built on the first ask once every
    /// block is read, or `None` where more than [`PRESENTATION_REACH_MAX`] blocks may hold
    /// presentation: there most nodes are near some, and their windows are read.
    fn presentation_reach(&self, text: &[u8]) -> Option<&PresentationReach> {
        let blocks = self.presentation_blocks(text);
        blocks
            .reach
            .get_or_init(|| {
                let marked: Vec<usize> = (0..blocks.states.len())
                    .filter(|&block| blocks.marked(text, block))
                    .take(PRESENTATION_REACH_MAX + 1)
                    .collect();
                // A node in a flow collection reads as presentation whatever its window holds, and
                // its collection's `[` or `{` is a mark, so a text holding one has it in a marked
                // block: such a text is left to the windows.
                let flow = marked.iter().any(|&block| {
                    let start = block * PRESENTATION_BLOCK;
                    text[start..(start + PRESENTATION_BLOCK).min(text.len())]
                        .iter()
                        .any(|&b| matches!(b, b'[' | b'{'))
                });
                if flow || marked.len() > PRESENTATION_REACH_MAX {
                    return None;
                }
                // The bounds below are found by binary search, which needs every open's text
                // position in order: the compact encoding is only built for such positions.
                // An explicit key with no value (`? k`) has the parser place its null out of
                // order, and its index keeps the dense encoding: there the windows are read.
                let opens = self.bp.total_ones();
                if !self.open_positions.is_compact() || self.open_positions.len() != opens {
                    return None;
                }
                // The first open index whose text position satisfies `holds`, which is monotone;
                // an open with no position comes before every one that has one.
                let first_open = |holds: &dyn Fn(usize) -> bool| {
                    let (mut lo, mut hi) = (0, opens);
                    while lo < hi {
                        let mid = lo + (hi - lo) / 2;
                        if self.text_pos_by_open_idx(mid).is_some_and(holds) {
                            hi = mid;
                        } else {
                            lo = mid + 1;
                        }
                    }
                    lo
                };
                let first_placed = first_open(&|_| true);
                let blocks = marked
                    .into_iter()
                    .map(|block| {
                        let start = block * PRESENTATION_BLOCK;
                        let end = (start + PRESENTATION_BLOCK).min(text.len());
                        let clear = window_start_clear_of(text, end);
                        (first_open(&|at| at >= clear), first_open(&|at| at > start))
                    })
                    .collect();
                Some(PresentationReach {
                    first_placed,
                    blocks,
                })
            })
            .as_ref()
    }

    /// Whether the node at `bp_pos` of `text`, this index's own, may hold presentation that a
    /// copied node carries and its value does not
    /// ([`crate::jq::presentation_src::may_hold_presentation_in`], ADR-0030 P2, #5429), read over
    /// the node's own lines, and the text between it and the node before it, where its head
    /// comment, its key and the key's properties are: from the start of the line of the node
    /// before it in document order, the blank and comment lines above that, and one line of
    /// content above those with its own comment lines, to the next node after its subtree.
    pub fn may_hold_presentation(&self, text: &[u8], bp_pos: usize) -> bool {
        if self.reaches_no_presentation(text, bp_pos) {
            return false;
        }
        self.window_may_hold_presentation(text, bp_pos)
    }

    /// Whether the scalar at `bp_pos` of `text`, this index's own, may hold presentation, read
    /// over its own line only where that is enough: a mapping member's value that is not the
    /// mapping's first, standing on its key's line with no `,` on it, has its tag, anchor, quoting,
    /// spelling and line comment on that line (and the lines up to the next node, for a scalar
    /// that runs on), and nothing above it that a copy prints. Anywhere else this answers
    /// [`Self::may_hold_presentation`]. A narrower read of the same filter, so it too may answer
    /// a false positive and never a false negative (ADR-0030 P2, #5429): `--eval-all` asks it of
    /// every copied scalar, where the window also reads the line above, so a plain `v: 1.5` under
    /// `tags: [a, 'b']` read as presentation and its tree was built for nothing.
    pub fn scalar_may_hold_presentation(&self, text: &[u8], bp_pos: usize) -> bool {
        self.scalar_line_holds(text, bp_pos)
            .unwrap_or_else(|| self.may_hold_presentation(text, bp_pos))
    }

    /// [`Self::scalar_may_hold_presentation`]'s own-line read, or `None` where it does not apply.
    fn scalar_line_holds(&self, text: &[u8], bp_pos: usize) -> Option<bool> {
        // A leaf whose key, the sibling before it, is a leaf too and is not its mapping's first
        // (the first one's line comment can sit on the line that opens its mapping), read off the
        // parentheses next to it rather than by climbing to the parent.
        let bp = &self.bp;
        let close = bp_pos + 1;
        if bp_pos < 3
            || bp.is_open(close)
            || bp.is_open(bp_pos - 1)
            || !bp.is_open(bp_pos - 2)
            || bp.is_open(bp_pos - 3)
        {
            return None;
        }
        let start = self.bp_to_text_pos(bp_pos)?.min(text.len());
        // On its key's line, after `key:` and blanks, so any tag or anchor is on this line.
        let before = text[..start]
            .iter()
            .rposition(|&b| b != b' ' && b != b'\t')?;
        if text[before] != b':' {
            return None;
        }
        // A member of a flow mapping has its collection's punctuation on its lines: `{`, `[` and
        // their closers are marks the scan finds, and a line holding a `,` is read whole. The
        // scan back to the line's start stops at the first `,`, so that a flow mapping on one
        // long line (minified JSON) is not read from its start for each member (#5429).
        let line_start = match text[..before]
            .iter()
            .rposition(|&b| b == b'\n' || b == b',')
        {
            Some(at) if text[at] == b',' => return None,
            Some(nl) => nl + 1,
            None => 0,
        };
        let to = self
            .text_pos_by_open_idx(bp.rank1(close + 1))
            .filter(|&to| to >= start)
            .unwrap_or(text.len())
            .min(text.len());
        if text[start..to].contains(&b',') {
            return None;
        }
        Some(
            self.presentation_blocks(text)
                .may_hold_in(text, line_start, to),
        )
    }

    /// [`Self::may_hold_presentation`] by reading the node's window.
    fn window_may_hold_presentation(&self, text: &[u8], bp_pos: usize) -> bool {
        let Some(start) = self.bp_to_text_pos(bp_pos) else {
            return true;
        };
        let start = start.min(text.len());
        let blocks = self.presentation_blocks(text);
        // A node inside a flow collection: its presentation (an empty `y: ,` or `y }`, a `y`
        // with no `:`) is spelled with the collection's punctuation, which can be on lines
        // outside this node's own, so it is read as presentation outright.
        let in_flow = self
            .bp
            .parent(bp_pos)
            .and_then(|parent| self.bp_to_text_pos(parent))
            .is_some_and(|at| matches!(text.get(at), Some(b'{' | b'[')));
        if in_flow {
            return true;
        }
        let before = match self.bp.rank1(bp_pos) {
            0 => 0,
            open_idx => self
                .text_pos_by_open_idx(open_idx - 1)
                .filter(|&before| before <= start)
                .unwrap_or(0),
        };
        let line_start = |at: usize| {
            text[..at]
                .iter()
                .rposition(|&b| b == b'\n')
                .map_or(0, |nl| nl + 1)
        };
        // Back over the blank and comment lines above, where a head comment is: the node before
        // in document order can be on the same line (a sequence item's own node is its dash).
        // One line holding content above that is read too, with the comment lines above it: the
        // node before can stand on the line after its own presentation (an empty item's
        // `- # c` / `  !!str` is placed where its empty value is), and a comment on the line that
        // opens a mapping belongs to its first key (`k: &tc # note` / `  b: 1`), which yq prints
        // on that key's scalar value.
        let mut from = line_start(before);
        let mut content_lines = 1;
        while from > 0 {
            let above = line_start(from - 1);
            let first = text[above..from]
                .iter()
                .find(|&&b| !b.is_ascii_whitespace());
            if !matches!(first, None | Some(b'#')) {
                if content_lines == 0 {
                    break;
                }
                content_lines -= 1;
            }
            from = above;
        }
        // The next node after this one's subtree, in document order, or the end of the text.
        let to = self
            .bp
            .find_close(bp_pos)
            .and_then(|close| self.text_pos_by_open_idx(self.bp.rank1(close + 1)))
            .filter(|&to| to >= start)
            .unwrap_or(text.len());
        blocks.may_hold_in(text, from, to)
    }

    pub fn to_line_column(&self, offset: usize, text: &[u8]) -> (usize, usize) {
        self.ensure_lines(text).to_line_column(offset)
    }

    /// The BP position of each document's content node, in stream order (#4871).
    ///
    /// A cursor's `document_index` is its document's place in this list, found by binary
    /// search; counting the siblings that precede it made a pass over a stream of `n` documents
    /// cost `n` squared. Built from the root's children on first use, so a stream whose
    /// documents are never numbered keeps the memory.
    #[must_use]
    pub(crate) fn document_starts(&self) -> &[usize] {
        self.document_starts.get_or_init(|| {
            let bp = self.bp();
            let mut starts = Vec::new();
            let mut at = bp.first_child(0);
            while let Some(pos) = at {
                starts.push(pos);
                at = bp.next_sibling(pos);
            }
            starts
        })
    }

    /// Whether `text` could hold a mapping key that decodes to `<<`, so that a mapping's
    /// members need reading for merge keys. `false` is a proof that none does and `true` only
    /// that one might: it looks for the ways to spell the key, a literal `<<`, a double-quoted
    /// hex escape (`"\x3c\x3c"`, `"\u003c<"`) and an escaped line break that joins two `<`
    /// (`"<\` newline `  <"`), and answers from the first measurement afterwards (#4102).
    /// `text` must be the text the index was built from: the first answer is kept.
    ///
    /// A mapping with no merge key is the overwhelmingly common case, and finding that out
    /// reads every key of the mapping, so building the fields of a mapping `value()` at each
    /// of a wide mapping's members made a fan-out over them quadratic. Most documents never
    /// contain `<<`, and for them one pass over the bytes answers every mapping at once.
    #[must_use]
    pub(crate) fn may_have_merge_keys(&self, text: &[u8]) -> bool {
        // A JSON document has no merge key: `"<<"` is an ordinary string key there, which yq
        // neither expands nor hides from `keys` and `to_entries` (#3600).
        if self.canonicalize_numbers {
            return false;
        }
        *self.may_have_merge_keys.get_or_init(|| {
            // `contains` is the standard library's byte search, which is what a document with
            // none of the byte pays; the loops below walk the occurrences of one that has some.
            let mut rest = text;
            if rest.contains(&b'<') {
                while let Some(at) = rest.iter().position(|&b| b == b'<') {
                    if rest.get(at + 1) == Some(&b'<') {
                        return true;
                    }
                    rest = &rest[at + 1..];
                }
            }
            let mut rest = text;
            if rest.contains(&b'\\') {
                while let Some(at) = rest.iter().position(|&b| b == b'\\') {
                    if matches!(rest.get(at + 1), Some(b'x' | b'u' | b'U' | b'\n' | b'\r')) {
                        return true;
                    }
                    // Skip the escaped byte too, so `\\x` (a backslash, then `x`) is not read as `\x`.
                    rest = rest.get(at + 2..).unwrap_or(&[]);
                }
            }
            false
        })
    }

    /// Whether `text` could hold a mapping key that go-yaml cannot write as a simple key: one
    /// decoding to over 128 bytes, or to a line break (#4950). `false` is a proof that none does
    /// and `true` only that one might.
    ///
    /// A key is written on one line, so one over 128 bytes needs a run of more than 128 bytes
    /// with no line break, and such a run holds a whole aligned 64-byte block with none; a key
    /// that decodes to a line break, being on one line, spells it as an escape, so it needs a
    /// backslash. The answer is whether some aligned block has no `\n` or `\r`, or the text has
    /// a `\`, from one pass of the standard library's byte search, kept from the first
    /// measurement. `text` must be the text the index was built from.
    #[must_use]
    pub(crate) fn may_have_long_key(&self, text: &[u8]) -> bool {
        *self.may_have_long_key.get_or_init(|| {
            // A `?` may open an explicit key, which can fold several short lines into one
            // long key.
            text.contains(&b'\\')
                || text.contains(&b'?')
                || text
                    .chunks_exact(64)
                    .any(|block| !block.contains(&b'\n') && !block.contains(&b'\r'))
        })
    }

    /// Whether `text` may hold a #7141 `!!int`/`!!float` parse failure (cached per index).
    #[must_use]
    pub(crate) fn may_hold_bad_int(&self, text: &[u8]) -> bool {
        *self.may_hold_bad_int.get_or_init(|| {
            self.has_explicit_tags()
                || text.contains(&b'_')
                || text.chunks_exact(8).any(|b| {
                    b.iter()
                        .all(|c| c.is_ascii_hexdigit() || matches!(c, b'x' | b'X' | b'o' | b'O'))
                })
        })
    }

    /// Whether `text`, this index's own, may hold a plain scalar that is read as a string and that
    /// yq resolves to another type: a date (`2024-01-02`), a binary integer (`0b11`), an octal
    /// one spelled `0O17`, or a signed one with a base (`-0x1F`) (#10184). `false` is a proof that
    /// it holds none and `true` only that it might: each spells a digit before a `-`, a `b` or an
    /// `O`, or a sign before a `0`. Measured once per index.
    #[must_use]
    pub fn may_hold_bare_text(&self, text: &[u8]) -> bool {
        *self.may_hold_bare_text.get_or_init(|| {
            text.windows(2).any(|pair| {
                matches!(
                    pair,
                    [b'0'..=b'9', b'-' | b'b' | b'B' | b'O'] | [b'+' | b'-', b'0']
                )
            })
        })
    }

    /// [`Self::to_line_column`] with the column counted in characters, not bytes (#4364):
    /// `é: [1]` has its `[` at column 4, as yq's `column` says, where the byte column is 5.
    ///
    /// A character is a Unicode scalar value (a UTF-8 lead byte), as go-yaml counts runes, not
    /// grapheme clusters: `e` followed by a combining accent is two columns. Bytes that are not
    /// valid UTF-8 count one column each. The byte column stays what [`Self::to_line_column`]
    /// answers (and what `yq-locate` and [`Self::to_offset`] use); an ASCII document, the
    /// common case, is answered from it without reading the line.
    pub fn to_line_char_column(&self, offset: usize, text: &[u8]) -> (usize, usize) {
        let (line, byte_column) = self.to_line_column(offset, text);
        if *self.text_is_ascii.get_or_init(|| text.is_ascii()) {
            return (line, byte_column);
        }
        // The line starts `byte_column - 1` bytes before `offset`; an offset past the end of the
        // text adds its overshoot as one column per byte.
        let line_start = offset.saturating_sub(byte_column - 1).min(text.len());
        let end = offset.min(text.len());
        let overshoot = offset - end;
        let characters = text[line_start..end]
            .iter()
            .filter(|byte| (**byte & 0xC0) != 0x80)
            .count();
        (line, characters + overshoot + 1)
    }

    /// The `(lines, columns)` yq leaves out of its `line`/`column` numbering, from the
    /// leading preamble of the text (#4363). Computed by `measure` on first use, then cached.
    #[inline]
    pub(crate) fn yq_preamble(&self, measure: impl FnOnce() -> (usize, usize)) -> (usize, usize) {
        *self.yq_preamble.get_or_init(measure)
    }

    /// The offset just past each U+0085, U+2028 and U+2029 in `text`, ascending: the line breaks
    /// go-yaml counts that [`Self::to_line_column`] does not (#8703). Only yq's `line` and
    /// `column` read them; the editor line stays `\n`, `\r\n` and `\r`. An ASCII text, the
    /// common case, has none. `text` must be the text the index was built from.
    pub(crate) fn unicode_break_ends(&self, text: &[u8]) -> &[usize] {
        self.unicode_break_ends.get_or_init(|| {
            if *self.text_is_ascii.get_or_init(|| text.is_ascii()) {
                return Vec::new();
            }
            (0..text.len())
                .filter_map(|pos| {
                    let len = unicode_break_len(text, pos);
                    (len > 0).then_some(pos + len)
                })
                .collect()
        })
    }

    /// Convert (line, column) to a byte offset using the line index.
    ///
    /// Lines and columns are 1-based to match common editor conventions.
    /// Returns None if the line/column is out of bounds.
    ///
    /// The line index is built lazily on first call from `text`.
    ///
    /// # Example
    ///
    /// ```
    /// use succinctly::yaml::YamlIndex;
    ///
    /// let yaml = b"name: Alice\nage: 30";
    /// let index = YamlIndex::build(yaml).unwrap();
    ///
    /// // Line 1, column 1 is offset 0
    /// assert_eq!(index.to_offset(1, 1, yaml), Some(0));
    ///
    /// // Line 2, column 1 is offset 12 (first char after newline)
    /// assert_eq!(index.to_offset(2, 1, yaml), Some(12));
    /// ```
    #[inline]
    pub fn to_offset(&self, line: usize, column: usize, text: &[u8]) -> Option<usize> {
        self.ensure_lines(text).to_offset(line, column)
    }

    /// Lazily build and cache the line index from the source text.
    ///
    /// The first caller's `text` wins for the lifetime of the index, so a
    /// later call with different text silently reads the first one's line
    /// map. The debug assertion catches the cheap half of that mistake.
    #[inline]
    fn ensure_lines(&self, text: &[u8]) -> &crate::text::LineIndex {
        let lines = self
            .lines
            .get_or_init(|| crate::text::LineIndex::build(text));

        debug_assert_eq!(
            lines.text_len(),
            text.len(),
            "line index was built from different text ({} bytes) than this call passed ({} bytes)",
            lines.text_len(),
            text.len()
        );

        lines
    }
}

/// Bytes of text in one [`PresentationBlocks`] block.
const PRESENTATION_BLOCK: usize = 4096;

/// The most blocks that may hold presentation for which a [`PresentationReach`] is built.
const PRESENTATION_REACH_MAX: usize = 64;

/// The first line start in `text` from which the window [`YamlIndex::may_hold_presentation`]
/// reads starts at `end` or later: the start of the line after the second line holding content
/// (anything but blanks and a comment) among the line holding byte `end - 1` and those after
/// it. The window of a node whose node before stands on a line starting there or later passes
/// over at most one line holding content above that line, and the lines between, so it starts
/// after the second of those lines. `text.len() + 1` where there are no two such lines.
fn window_start_clear_of(text: &[u8], end: usize) -> usize {
    let mut at = text[..end.saturating_sub(1).min(text.len())]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |nl| nl + 1);
    let mut content = 0;
    while at < text.len() {
        let line_end = text[at..]
            .iter()
            .position(|&b| b == b'\n')
            .map_or(text.len(), |nl| at + nl);
        let first = text[at..line_end]
            .iter()
            .find(|&&b| !b.is_ascii_whitespace());
        at = line_end + 1;
        if !matches!(first, None | Some(b'#')) {
            content += 1;
            if content == 2 {
                return at;
            }
        }
    }
    text.len() + 1
}

/// Which blocks of an index's text may hold presentation that a copied node carries and its value
/// does not (ADR-0030 P2, #5429), so that a node's lines are read only where its block does.
///
/// A block is plain when no byte of it, read with the byte after it, is one
/// [`crate::jq::presentation_src::may_hold_presentation_in`] looks for: that predicate is a
/// function of the byte's position alone, so a window over plain blocks holds none of them either
/// and the answer for it is the one the scan of the window would give. Each block is read on the
/// first ask, so a query that reads a few nodes of a large document reads their blocks only, and a
/// document with a header comment reads the rest of its blocks as plain.
#[derive(Clone, Debug)]
struct PresentationBlocks {
    /// Per block: 0 not read yet, 1 plain, 2 may hold presentation.
    states: Vec<core::cell::Cell<u8>>,
    /// Where nodes reach the blocks that may hold presentation, when there are few of them:
    /// [`YamlIndex::presentation_reach`].
    reach: OnceCell<Option<PresentationReach>>,
}

/// For each block that may hold presentation, in text order, the open indices that bound the
/// nodes whose window can reach it ([`YamlIndex::presentation_reach`]): a node whose window
/// starts after the block opens no earlier than `after`, and one whose window ends before it has
/// the next node after its subtree before `beyond`.
#[derive(Clone, Debug)]
struct PresentationReach {
    /// The first open index with a text position: a node from it on has one, as does the node
    /// before it.
    first_placed: usize,
    /// Per marked block: `(after, beyond)`.
    blocks: Vec<(usize, usize)>,
}

impl PresentationBlocks {
    fn new(text: &[u8]) -> Self {
        Self {
            states: (0..text.len().div_ceil(PRESENTATION_BLOCK))
                .map(|_| core::cell::Cell::new(0))
                .collect(),
            reach: OnceCell::new(),
        }
    }

    /// Whether block `block` of `text` may hold presentation, read on the first ask.
    fn marked(&self, text: &[u8], block: usize) -> bool {
        let state = &self.states[block];
        match state.get() {
            1 => false,
            2 => true,
            _ => {
                let from = block * PRESENTATION_BLOCK;
                let marked = crate::jq::presentation_src::may_hold_presentation_in(
                    text,
                    from,
                    (from + PRESENTATION_BLOCK).min(text.len()),
                );
                state.set(if marked { 2 } else { 1 });
                marked
            }
        }
    }

    /// [`crate::jq::presentation_src::may_hold_presentation_in`] for `text[from..to]`, without
    /// reading it where every block it spans is plain.
    fn may_hold_in(&self, text: &[u8], from: usize, to: usize) -> bool {
        let to = to.min(text.len());
        if from >= to {
            return false;
        }
        let spans_marked = (from / PRESENTATION_BLOCK..=(to - 1) / PRESENTATION_BLOCK)
            .any(|block| self.marked(text, block));
        spans_marked && crate::jq::presentation_src::may_hold_presentation_in(text, from, to)
    }
}

#[cfg(test)]
mod tests;
