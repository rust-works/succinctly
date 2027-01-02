//! YAML semi-indexing for succinct YAML parsing.
//!
//! This module provides semi-indexing for YAML 1.2 documents, enabling efficient
//! navigation using rank/select operations on the balanced parentheses (BP) tree.
//!
//! # Supported
//!
//! - Block mappings and sequences
//! - Flow mappings `{key: value}` and sequences `[a, b, c]`
//! - Nested flow containers (e.g., `{users: [{name: Alice}]}`)
//! - Simple scalars (unquoted, double-quoted, single-quoted)
//! - Block scalars: literal (`|`) and folded (`>`)
//! - Chomping modifiers: strip (`-`), keep (`+`), clip (default)
//! - Anchors (`&name`) and aliases (`*name`)
//! - Merge keys (`<<: *anchor`), including multiple sources (`<<: [*a, *b]`),
//!   resolved at query time in `YamlFields` (issue #171)
//! - Explicit keys (`?` / `:`)
//! - Multi-document streams (`---` / `...`), wrapped in an implicit root sequence
//! - Comments (ignored in block context)
//! - `%YAML` / `%TAG` directives — recognized and consumed; a directive's version is not
//!   surfaced (issue #225), and a `%TAG` handle (`!`, `!!`, or `!e!`) resolves the tags written
//!   with it for the document it precedes (issues #7234, #7363)
//! - Tags (`!!str`, `!custom`, verbatim `!<...>`) — resolved, matching `yq`: the 5
//!   core-schema tags (`!!str`/`!!null`/`!!bool`/`!!int`/`!!float`) force scalar-type
//!   coercion regardless of quoting style; any other tag (a custom tag,
//!   `!!seq`/`!!map`/`!!set`/`!!omap`, a `%TAG`-shorthand tag, verbatim) does not change
//!   resolution (issue #224). JSON output drops the tag either way, since JSON has no tag
//!   syntax; YAML output re-emits it verbatim on the scalar or key it decorated (matching
//!   `yq`), though a tag on a whole mapping/sequence (`!!seq [1, 2]`) is not yet preserved
//!   on that path. The explicit source tag, if any, is available via
//!   `YamlCursor::explicit_tag` — distinct from the pre-existing `YamlCursor::tag`, which
//!   is an *inferred* type label derived from the resolved value's shape, not the
//!   source text.
//!
//! # Validation
//!
//! `YamlIndex::build` performs minimal validation during indexing (structural recognition
//! only) and accepts many malformed documents. It is a non-validating loader: of the YAML
//! Test Suite's 94 invalid documents it rejects 12. Do not rely on a parse error to
//! detect malformed input. See `docs/compliance/yaml/limitations.md`.
//!
//! # Example
//!
//! ```ignore
//! use succinctly::yaml::{YamlIndex, YamlValue};
//!
//! // Block style
//! let yaml = b"name: Alice\nage: 30";
//! let index = YamlIndex::build(yaml)?;
//! let root = index.root(yaml);
//!
//! // Flow style
//! let yaml_flow = b"person: {name: Alice, age: 30}";
//! let index_flow = YamlIndex::build(yaml_flow)?;
//!
//! // Anchor and alias
//! let yaml_anchor = b"default: &def value\nref: *def";
//! let index_anchor = YamlIndex::build(yaml_anchor)?;
//! ```
//!
//! # Architecture
//!
//! YAML parsing uses an oracle + index model:
//!
//! 1. **Oracle** (sequential): Resolves YAML's context-sensitive grammar,
//!    tracks indentation/flow context, and emits IB/BP/TY bits.
//!
//! 2. **Semi-Index** (O(1) queries): Once built, navigation uses only the
//!    BP tree structure without re-parsing.
//!
//! The oracle handles block style (indentation-based), flow style
//! (bracket-based like JSON), anchors, aliases, and block scalars uniformly.

mod advance_positions;
mod block_unicode;
pub(crate) mod encode_style;
mod end_positions;
mod error;
#[doc(hidden)]
pub mod flow_layout;
mod index;
mod light;
mod line_break;
mod locate;
mod parser;
mod scalar;
pub mod simd;
pub mod validate;
mod yq_header;

/// Does `next` terminate a `-` sequence-entry indicator? That is whitespace, a line
/// break, or end of input.
///
/// The one definition of the terminator set. It lives at the module root because the
/// parser (which sees the next byte as it scans) and the reader (which indexes into the
/// text) both need it, and #332 was caused by each site spelling it out separately —
/// five copies with three different acceptance sets.
#[inline]
pub(crate) fn is_seq_indicator_next(next: Option<u8>) -> bool {
    matches!(next, Some(b' ' | b'\t' | b'\n' | b'\r') | None)
}

/// Position-aware twin of [`is_seq_indicator_next`] that also recognizes U+0085 (NEL), U+2028
/// (LS), and U+2029 (PS) as indicator-terminating line breaks (#8817).
#[inline]
pub(crate) fn is_seq_indicator_next_at(text: &[u8], pos: usize) -> bool {
    match text.get(pos) {
        None | Some(b' ' | b'\t' | b'\n' | b'\r') => true,
        Some(0xC2 | 0xE2) => block_unicode::unicode_break_len(text, pos) > 0,
        _ => false,
    }
}

pub(crate) use light::{is_blank_line, merge_view_recorded};
pub(crate) use parser::decode_tag_escapes;

/// Whether a header line (without its line break) is a `%YAML` directive indented by blanks, which yq's header slurp
/// keeps and go-yaml then reads as a comment: yq prints it as `# ` and the line (#6408). The one definition for the
/// streaming header, the DOM route's preamble and its rebuilt head (#7099).
pub(crate) fn is_indented_yq_directive_line(line: &[u8]) -> bool {
    let indent = line
        .iter()
        .take_while(|&&b| b == b' ' || b == b'\t')
        .count();
    indent > 0 && parser::starts_yq_yaml_directive(&line[indent..])
}

/// Does `text` at `pos` begin with the block sequence-entry indicator?
///
/// A `-` followed by anything outside [`is_seq_indicator_next`] (`-1`, `-`, `[-]`) starts
/// a plain scalar instead. A trailing `-` *is* an indicator (see #106).
#[inline]
pub(crate) fn starts_seq_entry(text: &[u8], pos: usize) -> bool {
    text.get(pos) == Some(&b'-') && is_seq_indicator_next_at(text, pos + 1)
}

/// Is the sequence-entry indicator at `pos` followed by content on the *same* line?
///
/// Deliberately narrower than [`starts_seq_entry`]: a bare `-` — line break or end of
/// input after it — is excluded. `YamlElements::uncons_cursor` uses this so that a bare
/// `-` keeps yielding the wrapper node rather than its child, because callers that use the
/// returned cursor *positionally* depend on it: `corpus_stats` counts bare-dash items by
/// the cursor's text position, and `is_yaml_cursor_container` decides block-vs-inline YAML
/// layout from it.
///
/// Value decoding is unaffected either way — `value()` applies the wider
/// [`starts_seq_entry`] and unwraps a bare-`-` wrapper itself.
#[inline]
pub(crate) fn starts_inline_seq_entry(text: &[u8], pos: usize) -> bool {
    text.get(pos) == Some(&b'-') && matches!(text.get(pos + 1), Some(b' ' | b'\t'))
}

/// Is the line at `from` *structural* — a block sequence entry (`- ` …) or a block
/// mapping entry (a `: ` value indicator before end of line) — rather than a plain
/// scalar or a flow node?
///
/// The one definition of "a leading tab here is illegal indentation". YAML forbids a
/// tab in indentation, but a tab is only *indentation* when block structure follows:
/// before a plain scalar it is separation and legal (`DK95/00` `foo:\n \tbar`, `UV7Q`
/// `x:\n - x\n  \tx`), while before a key or a `-` it is not (`DK95/06`). The loader
/// ([`parser::Parser::parse_document_line`]) and the strict validator
/// ([`validate::Validator::scan_line`]) must classify a line identically, so they share
/// this one spelling — #106 and #332 were both a predicate copied to several sites and
/// then diverging. `tests/yaml_tab_indentation_tests.rs` pins the two call sites
/// against each other (#173).
///
/// Leading spaces and tabs are skipped first, so `from` may point at either.
///
/// A flow node is deliberately *not* structural: a root flow node's leading separation
/// may contain tabs (`Q5MG` `\t{}`, `6CA3` `\t[…]`), and a `:` inside the collection is
/// flow syntax rather than a block value indicator, so scanning on would misread
/// `\t{a: 1}` as block structure while `\t{}` reads as a node.
///
/// The `:` must be a *value indicator*, so the scan skips what cannot hold one: a
/// quoted scalar (`\t"x: y"` is a node, `\t"b": 1` is a key) and a comment
/// (`\t# c: d`). Both quoted-scalar forms use [`quoted_span_end`] to find the true
/// close, however many lines it takes — but a scalar that runs past the line break
/// is a node whatever follows it, so *this* scan stops there rather than resuming
/// after the close. That is the deliberate difference from
/// [`validate::Validator::line_kind`], which asks a related question about a whole
/// block-context line: a value on a later line does not change whether *this* line
/// opened a node, so it resumes scanning after the close instead. The two used to
/// hand-roll independent quote scans (#382); now they share `quoted_span_end` and
/// differ only in what each does with its answer.
#[inline]
pub(crate) fn line_is_structural(text: &[u8], from: usize) -> bool {
    let mut i = from;
    while matches!(text.get(i), Some(b' ' | b'\t')) {
        i += 1;
    }
    // A flow node, not block structure — see the doc comment.
    if matches!(text.get(i), Some(b'{' | b'[')) {
        return false;
    }
    if starts_seq_entry(text, i) {
        return true;
    }
    // A `"`, `'` or `#` is only itself at a node position — at the start of the
    // content or after separation. Mid-scalar they are ordinary content, and the
    // `:` after them is a real indicator (`foo#bar: baz`, `foo"bar: baz`).
    let content_start = i;
    // A block mapping entry: a `:` value indicator somewhere on this line.
    while let Some(&b) = text.get(i) {
        match b {
            b'\n' | b'\r' => return false,
            0xC2 | 0xE2 if block_unicode::unicode_break_len(text, i) > 0 => return false,
            // Everything past a comment is comment text, so no indicator follows.
            b'#' if after_separation(text, content_start, i) => return false,
            b'"' | b'\'' if after_separation(text, content_start, i) => {
                match quoted_span_end(text, i) {
                    QuotedSpanEnd::ClosedSameLine(end) => i = end,
                    // Crosses the line break (or never closes): a multi-line
                    // scalar, hence a node whatever follows it.
                    QuotedSpanEnd::ClosedAcrossLines(_) | QuotedSpanEnd::Unterminated => {
                        return false
                    }
                }
            }
            b':' if is_seq_indicator_next_at(text, i + 1) => return true,
            _ => i += 1,
        }
    }
    false
}

/// Is the `"`, `'` or `#` byte at `i` a real delimiter — at `content_start` or right
/// after a space/tab — rather than glued to preceding scalar content (`foo"bar`,
/// `foo#bar`)? Mid-scalar, these bytes are ordinary content and a `:` after them is a
/// real value indicator.
///
/// Shared by [`line_is_structural`] and [`validate::Validator::line_kind`] — #382
/// found `line_kind`'s quote arms missing this gating (its comment arm already had
/// its own copy of the same rule).
#[inline]
pub(crate) fn after_separation(text: &[u8], content_start: usize, i: usize) -> bool {
    i == content_start || matches!(text.get(i - 1), Some(b' ' | b'\t'))
}

/// Where the quoted scalar opening at `pos` (on its `"`/`'` byte) truly closes,
/// following it across as many raw line breaks as it takes — the flow-scalar
/// line-folding rule shared by both quote kinds.
///
/// This only locates the close; it does not validate escape sequences or
/// continuation-line indentation (see
/// [`validate::Validator::scan_double_quoted`]/[`validate::Validator::scan_single_quoted`]
/// for that, on the separate content-validation pass — this function does not
/// replace them and is not used by them).
///
/// [`line_is_structural`] and [`validate::Validator::line_kind`] used to hand-roll
/// three independent versions of this scan between them (one single-line-only, two
/// more inline and line-break-blind); this is the one definition, shared (#382).
pub(crate) fn quoted_span_end(text: &[u8], pos: usize) -> QuotedSpanEnd {
    let quote = text[pos];
    let mut i = pos + 1;
    let mut crossed_line = false;
    while let Some(&c) = text.get(i) {
        match c {
            b'\n' | b'\r' => {
                i += line_break::line_break_len(text, i);
                crossed_line = true;
            }
            0xC2 | 0xE2 if block_unicode::unicode_break_len(text, i) > 0 => {
                i += block_unicode::unicode_break_len(text, i);
                crossed_line = true;
            }
            // Inside `"…"`, `\` escapes the next byte — and a `\` before the line
            // break is a line continuation: it still folds the scalar onward.
            b'\\' if quote == b'"' => match text.get(i + 1) {
                None => return QuotedSpanEnd::Unterminated,
                Some(b'\n' | b'\r') => {
                    i += 1 + line_break::line_break_len(text, i + 1);
                    crossed_line = true;
                }
                Some(0xC2 | 0xE2) if block_unicode::unicode_break_len(text, i + 1) > 0 => {
                    i += 1 + block_unicode::unicode_break_len(text, i + 1);
                    crossed_line = true;
                }
                Some(_) => i += 2,
            },
            // Inside `'…'`, `''` is an escaped quote rather than the close.
            _ if c == quote => {
                if quote == b'\'' && text.get(i + 1) == Some(&b'\'') {
                    i += 2;
                } else {
                    let end = i + 1;
                    return if crossed_line {
                        QuotedSpanEnd::ClosedAcrossLines(end)
                    } else {
                        QuotedSpanEnd::ClosedSameLine(end)
                    };
                }
            }
            _ => i += 1,
        }
    }
    QuotedSpanEnd::Unterminated
}

/// The result of [`quoted_span_end`]: where a quoted scalar closes, and whether it
/// crossed a raw line break to get there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum QuotedSpanEnd {
    /// Closed on the same physical line it opened on; the offset just past the
    /// closing quote.
    ClosedSameLine(usize),
    /// Closed after crossing at least one raw line break; the offset just past the
    /// closing quote.
    ClosedAcrossLines(usize),
    /// No closing quote before the end of input.
    Unterminated,
}

/// Decodes a single-byte double-quoted YAML escape introducer (excluding line continuations and
/// variable-length `\x`/`\u`/`\U` escapes).
///
/// Shared by [`YQ_ONE_BYTE_ESCAPE`] (used in [`parser::Parser::parse_double_quoted`]) and the
/// double-quoted decoders in `light.rs` (#8801). `\'` is accepted for YAML (go-yaml, #8759) and
/// rejected for JSON-sourced strings. `\/` remains accepted here for library YAML 1.2
/// (`YamlIndex::build`), `-p json`, and lossy `yq-locate`, while [`YQ_ONE_BYTE_ESCAPE`] is
/// deliberately stricter and refuses `\/` in `succinctly yq` YAML mode (#8802, matching
/// `yq` v4.53.3 / go-yaml v3).
#[inline]
pub(crate) const fn decode_yaml_fixed_escape(b: u8, json_sourced: bool) -> Option<char> {
    match b {
        b'0' => Some('\0'),
        b'a' => Some('\x07'),
        b'b' => Some('\x08'),
        b't' | b'\t' => Some('\t'),
        b'n' => Some('\n'),
        b'v' => Some('\x0B'),
        b'f' => Some('\x0C'),
        b'r' => Some('\r'),
        b'e' => Some('\x1B'),
        b' ' => Some(' '),
        b'"' => Some('"'),
        b'\'' => {
            if json_sourced {
                None
            } else {
                Some('\'')
            }
        }
        b'/' => Some('/'),
        b'\\' => Some('\\'),
        b'N' => Some('\u{0085}'),
        b'_' => Some('\u{00A0}'),
        b'L' => Some('\u{2028}'),
        b'P' => Some('\u{2029}'),
        _ => None,
    }
}

/// Fast O(1) table of single-byte double-quoted YAML escape introducers accepted in yq mode
/// (`0abt\tnvfre "'\N_LP\n\r`), derived directly from [`decode_yaml_fixed_escape`] except for
/// `b'/'`, where `YQ_ONE_BYTE_ESCAPE` is deliberately stricter (#8802, matching `yq` v4.53.3 /
/// go-yaml v3): `succinctly yq` YAML mode refuses `\/`, while library YAML 1.2
/// (`YamlIndex::build`), `-p json`, and lossy `yq-locate` continue to accept `\/` (#8801).
pub(crate) const YQ_ONE_BYTE_ESCAPE: [bool; 256] = {
    let mut table = [false; 256];
    let mut b = 0usize;
    while b < 256 {
        let byte = b as u8;
        table[b] = (byte != b'/' && decode_yaml_fixed_escape(byte, false).is_some())
            || byte == b'\n'
            || byte == b'\r';
        b += 1;
    }
    table
};

/// Parses ASCII hex digits into a `u32`, returning `None` if any byte is not a hex digit.
#[inline]
pub(crate) fn parse_yaml_hex(hex: &[u8]) -> Option<u32> {
    let mut value = 0u32;
    for &b in hex {
        let digit = match b {
            b'0'..=b'9' => b - b'0',
            b'a'..=b'f' => b - b'a' + 10,
            b'A'..=b'F' => b - b'A' + 10,
            _ => return None,
        };
        value = value * 16 + u32::from(digit);
    }
    Some(value)
}

/// Decodes `\xNN` whose `x` is at `bytes[at]`, returning `(char, last_consumed_index)`.
#[inline]
pub(crate) fn decode_yaml_x_escape(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let rest = bytes.get(at + 1..)?;
    if rest.len() < 2 {
        return None;
    }
    let val = parse_yaml_hex(&rest[..2])?;
    Some((char::from_u32(val)?, at + 2))
}

/// Decodes YAML `\uNNNN` (strict: rejects UTF-16 surrogates) whose `u` is at `bytes[at]`,
/// returning `(char, last_consumed_index)`.
#[inline]
pub(crate) fn decode_yaml_u_escape_strict(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let rest = bytes.get(at + 1..)?;
    if rest.len() < 4 {
        return None;
    }
    let codepoint = parse_yaml_hex(&rest[..4])?;
    Some((char::from_u32(codepoint)?, at + 4))
}

/// Decodes `\UNNNNNNNN` whose `U` is at `bytes[at]`, returning `(char, last_consumed_index)`.
#[inline]
pub(crate) fn decode_yaml_big_u_escape(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let rest = bytes.get(at + 1..)?;
    if rest.len() < 8 {
        return None;
    }
    let codepoint = parse_yaml_hex(&rest[..8])?;
    Some((char::from_u32(codepoint)?, at + 8))
}

/// Byte width of a multi-byte Unicode line break (U+0085, U+2028, U+2029) at `bytes[at]`.
#[inline]
pub(crate) fn unicode_line_break_len(bytes: &[u8], at: usize) -> Option<usize> {
    match bytes.get(at..)? {
        [0xC2, 0x85, ..] => Some(2),
        [0xE2, 0x80, 0xA8 | 0xA9, ..] => Some(3),
        _ => None,
    }
}

/// Validates a multi-byte or hex double-quoted escape whose introducer byte is at `bytes[at]`
/// (the cold path after [`YQ_ONE_BYTE_ESCAPE`] returns `false`, #8801).
pub(crate) fn yq_long_escape_ok(bytes: &[u8], at: usize) -> bool {
    match bytes.get(at) {
        Some(b'x') => decode_yaml_x_escape(bytes, at).is_some(),
        Some(b'u') => decode_yaml_u_escape_strict(bytes, at).is_some(),
        Some(b'U') => decode_yaml_big_u_escape(bytes, at).is_some(),
        Some(0xC2 | 0xE2) => unicode_line_break_len(bytes, at).is_some(),
        _ => false,
    }
}

/// Validates that a JSON `\uXXXX` escape whose `u` is at `bytes[at]` is followed by 4 ASCII hex
/// digits (#8511). Surrogates are permitted here because yq's JSON reader decodes pairs and turns
/// lone surrogates into U+FFFD (#3589).
#[inline]
pub(crate) fn json_u_escape_ok(bytes: &[u8], at: usize) -> bool {
    bytes
        .get(at + 1..)
        .is_some_and(|rest| rest.len() >= 4 && parse_yaml_hex(&rest[..4]).is_some())
}

#[doc(hidden)] // shared with the `succinctly yq` DOM writer; not a supported API
pub use encode_style::{
    go_yaml_block_scalar, go_yaml_explicit_key_scalar, go_yaml_forces_double_quotes,
    go_yaml_key_is_simple, go_yaml_multiline_scalar, go_yaml_resolved_tag,
    go_yaml_single_quoted_line_feed, go_yaml_unicode_separator_scalar, has_unwritable_char,
    opens_block_scalar,
};
pub use encode_style::{
    go_yaml_dom_scalar, go_yaml_double_quoted_scalar, go_yaml_tagged_str_scalar,
};
pub use error::YamlError;
pub use index::YamlIndex;
pub use light::collect_merge_info_with_overridden;
#[doc(hidden)] // shared with the `succinctly yq` DOM writer; not a supported API
pub use light::deeper_yaml_indent;
#[doc(hidden)] // held by the `succinctly yq` runner; not a supported API
pub use light::JsonResultRun;
pub use light::{collect_alias_groups, collect_merge_info, collect_merged_members};
pub use light::{
    format_float_with_fraction, format_float_yq, format_float_yq_yaml, format_float_yq_yaml_nested,
    stream_json_sequence, stream_yaml_sequence, yq_float_is_scientific, ChompingIndicator,
    YamlCursor, YamlElements, YamlField, YamlFields, YamlNumber, YamlString, YamlValue,
};
#[doc(hidden)]
pub use light::{holds_spelled_scalars, may_hold_merge_keys, merge_value_positions};
pub(crate) use light::{
    int_past_i64_failure, tagged_float_failure, tagged_int_failure, underscored_float_failure,
};
#[doc(hidden)] // shared with the `succinctly yq` DOM writer; not a supported API
pub use light::{is_merge_tag, reported_tag};
pub use light::{merge_anchor_to_spec, set_merge_anchor_to_spec};
pub use locate::{locate_offset, locate_offset_detailed, LocateResult};
#[cfg(feature = "std")]
pub use parser::note_front_matter_read_as_text;
pub use scalar::whole_float_as_int;
#[doc(hidden)]
pub use scalar::NONFINITE_LITERALS;
#[doc(hidden)]
pub use scalar::{bool_text_needs_tag, overflowed_int_json_text};
pub use scalar::{
    int_text_reads_back_as_string, is_non_specific_tag, is_signed_prefixed_int_text,
    is_spelled_float, is_spelled_int, spelled_float_json_text, spelled_int_json_text,
    yq_json_number_text, yq_json_number_text_for,
};
pub(crate) use scalar::{
    is_overflowed_int_literal, is_zero_padded_with_8_or_9, nonfinite_literal_index,
    nonfinite_literal_value,
};
pub use scalar::{is_underscored_float, needs_explicit_float_tag_in_yaml};
pub use scalar::{
    resolve_plain, resolve_plain_sourced, resolve_plain_yq, resolve_tagged, yq_tagged_no_match,
    ResolvedScalar,
};
pub(crate) use scalar::{
    spelled_int_value, underscored_float_value, underscores_sit_between_digits,
};
pub use yq_header::glue_after_leading_marker_text;
pub(crate) use yq_header::slurped_header_end;

#[cfg(test)]
mod tests {
    use super::*;

    /// Pins the classification that decides whether a leading tab is illegal
    /// indentation. Each row names the YAML Test Suite case it stands for, so the
    /// rule cannot be widened without someone re-deciding a named case (#173).
    #[test]
    fn line_is_structural_classifies_block_structure_only() {
        for (text, want) in [
            // Block structure: the tab before it is indentation, and illegal.
            (&b"\tb: 2\n"[..], true),
            (&b"\t- a\n"[..], true),
            (&b"\tkey:\n"[..], true), // `:` at end of line is still an indicator
            (&b"  \tb: 2\n"[..], true), // leading spaces are skipped
            // Plain scalars: the tab is separation, and legal.
            (&b"\tbar\n"[..], false), // DK95/00 `foo:\n \tbar`
            (&b"\tx\n"[..], false),   // UV7Q `x:\n - x\n  \tx`
            (&b"\ta:b\n"[..], false), // `:` not followed by whitespace is content
            (&b"\t-1\n"[..], false),  // Y79Y/010: `-1` is a scalar, not an entry
            (&b"\tbar"[..], false),   // end of input, no line break
            // Flow nodes: a root flow node's separation may contain tabs, and a `:`
            // inside the collection is flow syntax, not a block value indicator.
            (&b"\t{}\n"[..], false),     // Q5MG
            (&b"\t{a: 1}\n"[..], false), // same node, now with a `:` inside
            (&b"\t[\n"[..], false),      // 6CA3
            (&b"\t[a: 1]\n"[..], false),
            // Quoted scalars: the `:` inside one is content, so the line is a node —
            // but a quoted *key* is still a mapping entry.
            (&b"\t\"x: y\"\n"[..], false),
            (&b"\t'x: y'\n"[..], false),
            (&b"\t\"b\": 1\n"[..], true),
            (&b"\t'b': 1\n"[..], true),
            (&b"\t\"a\\\": b\"\n"[..], false), // `\"` is an escaped quote, not the close
            (&b"\t'a'': b'\n"[..], false),     // `''` likewise
            (&b"\t&an \"x: y\"\n"[..], false), // a quote after separation still opens
            (&b"\t\"x: y\n"[..], false),       // unterminated: a multi-line scalar
            (&b"\t\"x\\\n"[..], false),        // `\` continues it onto the next line
            (&b"\tfoo\"bar: baz\n"[..], true), // mid-scalar `\"` is content, `: ` is real
            // Comments: everything past one is comment text.
            (&b"\t# c: d\n"[..], false),
            (&b"\tfoo # c: d\n"[..], false),
            (&b"\tfoo#bar: baz\n"[..], true), // `#` glued to a scalar is content
            // Nothing at all.
            (&b"\t\n"[..], false),
            (&b"\t"[..], false),
        ] {
            assert_eq!(
                line_is_structural(text, 0),
                want,
                "line_is_structural({text:?})"
            );
        }
    }

    /// `from` may point at either a space or a tab, and the scan starts there —
    /// the loader passes the position of the tab, the validator the position of
    /// the first non-space.
    #[test]
    fn line_is_structural_starts_scanning_at_the_given_offset() {
        let text = b"a: 1\n  \tb foo\n";
        assert!(line_is_structural(text, 0)); // line 1: `a: 1`
                                              // Line 2 is a plain scalar, so every offset within it agrees — and the scan
                                              // must stop at the line break rather than running on into line 1's `:`.
        assert!(!line_is_structural(text, 5)); // start of line 2's indentation
        assert!(!line_is_structural(text, 7)); // the tab itself
        assert!(!line_is_structural(text, 8)); // the content
    }

    /// `quoted_span_end` follows a quoted scalar across as many raw line breaks as
    /// it takes to find its true close. `line_is_structural` only wants same-line
    /// closes and treats both `ClosedAcrossLines` and `Unterminated` as "a node";
    /// `line_kind` (validate.rs) uses the full cross-line answer.
    #[test]
    fn quoted_span_end_follows_a_scalar_across_lines() {
        use QuotedSpanEnd::*;
        assert_eq!(quoted_span_end(b"\"ab\" rest", 0), ClosedSameLine(4));
        assert_eq!(quoted_span_end(b"'ab' rest", 0), ClosedSameLine(4));
        assert_eq!(quoted_span_end(b"\"a\\\"b\" rest", 0), ClosedSameLine(6)); // `\"` inside
        assert_eq!(quoted_span_end(b"'a''b' rest", 0), ClosedSameLine(6)); // `''` inside
        assert_eq!(quoted_span_end(b"\"ab\nc\"", 0), ClosedAcrossLines(6)); // crosses a break
        assert_eq!(quoted_span_end(b"'ab\nc'", 0), ClosedAcrossLines(6));
        assert_eq!(quoted_span_end(b"\"ab\r\nc\"", 0), ClosedAcrossLines(7)); // CRLF counted as width 2
        assert_eq!(quoted_span_end(b"\"ab\\\nc\"", 0), ClosedAcrossLines(7)); // escaped break still folds
        assert_eq!(quoted_span_end(b"\"ab", 0), Unterminated); // end of input
        assert_eq!(quoted_span_end(b"\"ab\\", 0), Unterminated); // trailing `\`
        assert_eq!(quoted_span_end(b"\"ab\nc", 0), Unterminated); // crosses a line, never closes
    }
}
