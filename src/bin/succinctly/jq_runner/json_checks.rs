//! Converting a semi-indexed document to a value, with the checks the index does not make.

use super::*;

/// Convert StandardJson to JqValue, preserving lazy cursor references.
///
/// **Phase 1 Lazy Optimization**: Arrays and objects store `JqValue::Cursor` for
/// each child instead of recursively materializing. This defers allocation until
/// the value is actually needed (e.g., for computation or output formatting).
///
/// Errors (#1192) rather than silently degrading when a top-level result
/// string (or an immediate key of a top-level result object) passes
/// structural validation but fails to *decode* -- this used to substitute an
/// empty string for such a value, and an empty-string *key* (colliding
/// multiple decode-failing keys together) for such a key, instead of
/// surfacing a real error. Only the immediate level is checked here because
/// array/object children stay lazy (`JqValue::Cursor`) rather than
/// recursively converting -- a decode failure nested deeper is caught later,
/// if and when that child cursor is itself materialized.
///
/// Also errors (#1194) on a *structurally* malformed member -- a key that is
/// not a string, or a child with no sibling to pair as its value. That is a
/// different failure from a decode failure: the text was never `key: value`,
/// and the semi-index accepted it only because bracket matching did.
/// `parent_cursor` supplies the document text the strict validator re-reads
/// to name the error; it was unused before that.
pub(super) fn standard_json_to_jq_value<'a, W: Clone + AsRef<[u64]>>(
    value: StandardJson<'a, W>,
    parent_cursor: &JsonCursor<'a, W>,
) -> Result<JqValue<'a, W>, EvalError> {
    // STYLE-0013-TAIL: `child_tail_gap_ok` is callable (both arms hold a
    // child cursor) and would close the trailing-comma half. Only the
    // zero-child half is genuinely blocked: that needs a *container* cursor,
    // and this is the true top level -- the one entry point with none to
    // give, the same documented gap `owned_from_standard_json_at_depth`'s
    // own comment describes. Wiring in the callable half is a behaviour
    // change, still untaken. #2594 did not reach this site: it closed the
    // zero-child gap in the evaluator arms that *do* hold a container
    // cursor, and by the time a value arrives here the walk that produced
    // it has already been checked there.
    // STYLE-0013: `preceding_gap_ok` directly, not `key_delimiter_ok`/
    // `value_delimiter_ok` -- this is the CLI-crate lazy materializer, not
    // `DocumentFields`-generic, and its array/object arms below already
    // hold the child/key/value cursors' own resolved `text_position()`
    // rather than an unresolved `DocumentValue`, so routing through the
    // library-side wrappers would re-derive a position this walk already
    // has for free.
    Ok(match value {
        StandardJson::Null => JqValue::Null,
        StandardJson::Spelled(kind, _) => kind.as_bool().map_or(JqValue::Null, JqValue::Bool),
        StandardJson::Bool(b) => JqValue::Bool(b),
        // A reindex-bridge token (#3034) is a computed value, not a
        // spelling: decode it here, so a `RawNumber` only ever holds
        // document text and its readers (`OwnedValue::from_number_bytes`,
        // `format_raw_number`) never see a token.
        StandardJson::Number(n) => match n.bridge_computed_int() {
            // #6275: a computed integer is the bare `Int` it was, as `from_json_number` reads it.
            Some(i) => JqValue::Int(i),
            None => match n.bridge_value() {
                Some(f) => JqValue::Float(f),
                // Use RawNumber to preserve original formatting like "4e4"
                None => JqValue::RawNumber(n.raw_bytes()),
            },
        },
        StandardJson::String(s) => {
            // Keep string lazy - use raw bytes reference instead of decoding
            JqValue::String(
                s.as_str()
                    .map_err(|e| EvalError::decode_failure(format!("{e}")))?
                    .to_string(),
            )
        }
        StandardJson::Array(elements) => {
            // LAZY: Store cursor references instead of materializing children
            //
            // #2211 code review: this walk used to validate *nothing* about
            // the delimiter preceding each element -- not even the older
            // #1677 missing/doubled-comma-between-two-real-elements check
            // `print_json`'s own array arm (`check_preceding_delimiter`) and
            // `eval_generic::to_owned_cursor_at_depth`'s array loop already
            // perform. Only the top level (`GenericResult::One`/`Many`)
            // reaches this function at all, and its own container position
            // is not available here by construction (`GenericResult::One`
            // is only ever produced when no cursor is being tracked for
            // *this* node -- see `Expr::Identity`'s own doc comment in
            // `eval_generic.rs`), so unlike its `to_owned_cursor_at_depth`/
            // `cursor_to_owned_at_depth` siblings this cannot also check an
            // apparently-*empty* container's own opening-to-closing gap
            // (`[,]`) -- there is no cursor for `[,]` itself to check that
            // against, only for its (zero) children. Each child's *own*
            // cursor is still valid and positioned regardless, so the
            // between-real-elements check below is fully safe.
            let mut items: Vec<JqValue<'a, W>> = Vec::new();
            for (i, child_cursor) in elements.cursor_iter().enumerate() {
                if let Some(pos) = child_cursor.text_position() {
                    let expected = if i == 0 { None } else { Some(b',') };
                    if !preceding_gap_ok(child_cursor.text(), pos, expected) {
                        return Err(EvalError::malformed_json_text(child_cursor.text()));
                    }
                }
                items.push(JqValue::Cursor(child_cursor));
            }
            JqValue::Array(items)
        }
        StandardJson::Object(fields) => {
            // LAZY: Store cursor references instead of materializing values
            let mut map: FieldMap<JqValue<'a, W>> = FieldMap::new();
            let mut remaining = fields;
            let mut is_first = true;
            while let Some((f, rest)) = remaining.uncons() {
                // A key that isn't `StandardJson::String` at all is a
                // structurally malformed key, not a decode failure. This used
                // to `continue`, dropping the field and everything that
                // depended on it while `length` went on counting it (#1194).
                let key = match f.key().decoded_key_str_checked()? {
                    Some(key) => key.into_owned(),
                    None => return Err(EvalError::malformed_json_text(parent_cursor.text())),
                };
                // #2211 code review: same missing #1677 check as the array
                // arm above -- neither the key's own preceding `,` nor the
                // value's own preceding `:` was ever validated here. Same
                // "no container-level cursor available" limitation as the
                // array arm for the apparently-*empty* case (`{,}`); each
                // real field's own key/value cursor is unaffected by that.
                let key_cursor = f.key_cursor();
                let value_cursor = f.value_cursor();
                if let Some(key_pos) = key_cursor.text_position() {
                    let expected = if is_first { None } else { Some(b',') };
                    if !preceding_gap_ok(key_cursor.text(), key_pos, expected) {
                        return Err(EvalError::malformed_json_text(key_cursor.text()));
                    }
                }
                if let Some(value_pos) = value_cursor.text_position() {
                    if !preceding_gap_ok(value_cursor.text(), value_pos, Some(b':')) {
                        return Err(EvalError::malformed_json_text(value_cursor.text()));
                    }
                }
                // Use cursor for value instead of materializing
                map.insert(key, JqValue::Cursor(value_cursor));
                remaining = rest;
                is_first = false;
            }
            // A child with no sibling to pair as a value: the object is
            // malformed and `uncons` would drop it silently (#1194).
            if remaining.ends_unpaired() {
                return Err(EvalError::malformed_json_text(parent_cursor.text()));
            }
            JqValue::Object(map.into())
        }
        // See `eval_generic::to_owned_at_depth`'s own `is_error` arm
        // (#1194/#1247): a structurally malformed value -- one the
        // semi-index accepted as a span but could not classify as any JSON
        // token -- raises rather than becoming `null`. #2286: decode_failure,
        // not new -- same class as the malformed member/delimiter errors,
        // confirmed live that real jq treats this uncatchably too.
        StandardJson::Error(msg) => return Err(EvalError::decode_failure(msg)),
    })
}

// =============================================================================
// Generic JSON Printer
// =============================================================================

// `preceding_gap_ok` (#1643) used to live here as a CLI-only check. #1677
// relocated it to `succinctly::json::light` so this printer and the
// evaluator's own object/array walk (`eval_generic.rs`) share one
// definition instead of drifting into two; see that function's own doc
// comment for the semi-index background (`json::standard::is_delim`
// treating `,`/`:` as invisible) and the backward-scan rationale.

// `following_gap_ok`/`trailing_gap_ok`/`scalar_end_pos` (#1676) used to live
// here as CLI-only checks, structurally identical to (but not calling)
// `succinctly::json::light`'s own private copies of the same predicates.
// #2263 migrated every call site here onto the `DocumentCursor`/
// `DocumentValue` trait methods #2243 added
// (`trailing_element_gap_ok`/`scalar_text_end`), which delegate to
// `json::light`'s copies -- so this printer and the evaluator's own
// object/array walk (`eval_generic.rs`) share one definition instead of
// three drifting copies, the same consolidation #1677 already did for
// `preceding_gap_ok`.

/// Array-element wrapper around [`preceding_gap_ok`]: element `index` (0-
/// based) must be preceded by `,`, except the first, which must be
/// preceded by nothing (#1643).
///
/// Called from the array arm's own validation pass, before any of `[`'s
/// contents are written -- same discipline as the object arm just below.
/// Since #3265 `out` is a per-record buffer, so this no longer decides what
/// reaches stdout; it fails fast, before rendering a container that cannot
/// print.
///
/// Returns the element's own `text_position()` on success, so the caller
/// can cache it and hand it to `print_json` as `known_text_pos` once the
/// write loop reaches that same element, instead of that recursive call
/// re-deriving the same rank/select lookup a second time -- a version
/// that didn't cache this measured 19-30% slower on `sjq -c .` (#1643,
/// see the PR): a document with many short elements pays for this lookup
/// once per element regardless, so paying for it *twice* per element,
/// once here and again moments later, was the entire regression, not the
/// gap check itself.
pub(super) fn check_preceding_delimiter<W: AsRef<[u64]>>(
    child_cursor: &JsonCursor<'_, W>,
    index: usize,
) -> Result<Option<usize>> {
    // STYLE-0013: `preceding_gap_ok` directly -- this is `print_json`'s
    // own array-arm helper, returning the resolved position for its
    // caller to cache and reuse (see this function's own doc comment on
    // why: a version that re-derived the position instead measured 19-30%
    // slower, #1643). `key_delimiter_ok`/`value_delimiter_ok` don't return
    // a position, so adopting either would give that back.
    let Some(start) = child_cursor.text_position() else {
        return Ok(None);
    };
    let expected = if index == 0 { None } else { Some(b',') };
    if !preceding_gap_ok(child_cursor.text(), start, expected) {
        return Err(
            MalformedJsonError::new(EvalError::malformed_json_text(child_cursor.text())).into(),
        );
    }
    Ok(Some(start))
}

/// Recursively validate every object/array in `cursor`'s subtree for a
/// missing or doubled `,`/`:` (#1643), via [`preceding_gap_ok`] -- the same
/// check `print_json`'s object/array arms perform, needed again here for a
/// caller that doesn't go through `print_json` at all.
///
/// The evaluator's own materializer performs no validation of its own; it
/// expects the caller to have done so first -- [`parse_json_stream`]'s
/// fallback below (which backs `-S`, `-C`, and `--slurp` -- none of which
/// route through `print_json`) used to call it directly on unvalidated
/// bytes, so `{"a" 1}` would silently materialize as `{"a":1}` under those
/// flags even though the default `sjq -c .` path already rejects it since
/// #1643.
///
/// `depth` guards against a stack overflow on adversarially deep input the
/// same way [`generic_to_owned`]'s own recursion does, but as a catchable
/// error (`check_nesting_depth`, #1818) rather than a panic
/// (`assert_nesting_depth`, #998): this walk runs *before* any user filter
/// evaluation even begins (`parse_json_stream`'s fallback, backing `-S`,
/// `-C`, `--slurp`, `--ascii-output`, `--slurpfile`, and any filter using
/// `input`/`inputs`), so there's no `try`/`catch`-reachability concern the
/// way there is for `to_owned`'s own hot-path guard -- and a clean,
/// reported error beats a bare panic exiting 101 with an un-jq-shaped
/// message, matching `print_json`'s own `anyhow::ensure!`-based guard for
/// the analogous case on the lazy identity-path (confirmed live: an
/// adversarially deep document between 256 and 384 levels used to panic
/// here uncaught -- `succinctly jq -c --sort-keys '.' deep.json` exited 101
/// with `thread 'main' panicked at ...: nesting depth exceeds limit of
/// 256` instead of a clean jq-channel error).
///
/// Not a hot path: `parse_json_stream_strict`'s `serde_json` validation
/// already runs first and only fails (routing here) for a real jq leniency
/// like a leading-zero number (#1094) or a genuinely malformed document, so
/// this walk is cold by construction and doesn't need `print_json`'s
/// `known_text_pos` reuse trick.
fn validate_json_delimiters<W: Clone + AsRef<[u64]>>(
    cursor: &JsonCursor<'_, W>,
    depth: usize,
) -> core::result::Result<(), EvalError> {
    // STYLE-0013-TAIL: this walk does check both halves -- `gap_start` is
    // `open_pos + 1` when no child was seen (`container_gap_ok`'s own body)
    // and the last child's gap end otherwise -- but through
    // `DocumentCursor::trailing_element_gap_ok(gap_start, ..)` with a
    // pre-resolved position, which no `Option<last>`-dispatching helper in
    // `TAIL_ROUTES` can express. Not a #2594 site: the empty case is
    // covered here.
    // STYLE-0013: `preceding_gap_ok` directly, in both the array and
    // object arms below -- this is the CLI's own cold-path validator
    // (this function's own doc comment above explains why it exists
    // instead of routing through `print_json`), reusing each child's
    // already-resolved `text_position()` via `value_at` (see `scalar_end_pos`'s
    // own doc comment) the same way `check_preceding_delimiter` does.
    // #6618: jq's ceiling counts containers, not the scalar a deepest container holds, so a
    // record 256 containers deep is accepted and one 257 deep is refused: the check is each
    // container's, at the depth it opens.
    match cursor.value() {
        StandardJson::Array(elements) => {
            check_nesting_depth(depth)?;
            let mut saw_any = false;
            let mut last_child = None;
            for (i, child) in elements.cursor_iter().enumerate() {
                saw_any = true;
                let start = child.text_position();
                if let Some(start) = start {
                    let expected = if i == 0 { None } else { Some(b',') };
                    if !preceding_gap_ok(child.text(), start, expected) {
                        return Err(EvalError::malformed_json_text(child.text()));
                    }
                }
                validate_json_delimiters(&child, depth + 1)?;
                // #1676: reuses `start` (already resolved above) via
                // `value_at` rather than `child.value()`, which would
                // re-derive it -- see `scalar_text_end`'s own doc comment.
                // Resolved for the last child only, after the loop (#5654: a container's
                // end is a scan).
                last_child = Some((child, start));
            }
            let last_gap_end = last_child
                .and_then(|(child, start)| start.and_then(|s| child.last_child_text_end(s)));
            // #1676: trailing `,` (`[1,2,]`) or a stray `,` in an
            // apparently-empty array (`[,]`), and (#5654) junk after a last element that is
            // itself a container -- `last_gap_end` is `None` when there's nothing to check
            // yet or the end cannot be told.
            if let Some(open_pos) = cursor.text_position() {
                let gap_start = if saw_any {
                    last_gap_end
                } else {
                    Some(open_pos + 1)
                };
                if let Some(gap_start) = gap_start {
                    if !cursor.trailing_element_gap_ok(gap_start, b']') {
                        return Err(EvalError::malformed_json_text(cursor.text()));
                    }
                }
            }
        }
        StandardJson::Object(fields) => {
            check_nesting_depth(depth)?;
            let mut remaining = fields;
            let mut field_index = 0usize;
            let mut last_value = None;
            while let Some((field, rest)) = remaining.uncons() {
                let StandardJson::String(k) = field.key() else {
                    return Err(EvalError::malformed_json_text(cursor.text()));
                };
                let value_cursor = field.value_cursor();
                let value_start = value_cursor.text_position();
                if let Some(value_start) = value_start {
                    let comma_expected = if field_index == 0 { None } else { Some(b',') };
                    if !preceding_gap_ok(cursor.text(), k.start(), comma_expected)
                        || !preceding_gap_ok(cursor.text(), value_start, Some(b':'))
                    {
                        return Err(EvalError::malformed_json_text(cursor.text()));
                    }
                }
                validate_json_delimiters(&value_cursor, depth + 1)?;
                // #1676: same `value_at`-reuse discipline as the array arm.
                last_value = Some((value_cursor, value_start));
                remaining = rest;
                field_index += 1;
            }
            if remaining.ends_unpaired() {
                return Err(EvalError::malformed_json_text(cursor.text()));
            }
            // #1676: same trailing/empty-gap check as the array arm above,
            // applied to the last field's *value*, a container included (#5654).
            let last_gap_end = last_value.and_then(|(value, start): (JsonCursor<'_, W>, _)| {
                start.and_then(|s| value.last_child_text_end(s))
            });
            if let Some(open_pos) = cursor.text_position() {
                let gap_start = if field_index > 0 {
                    last_gap_end
                } else {
                    Some(open_pos + 1)
                };
                if let Some(gap_start) = gap_start {
                    if !cursor.trailing_element_gap_ok(gap_start, b'}') {
                        return Err(EvalError::malformed_json_text(cursor.text()));
                    }
                }
            }
        }
        _ => {}
    }
    Ok(())
}

/// Materializes a complete JSON document into an `OwnedValue` via the
/// evaluator's own `generic_to_owned`, preceded by the #1643 delimiter
/// check `bytes` must already satisfy -- `validate_json_delimiters`'s own
/// `check_nesting_depth` call also converts `generic_to_owned`'s panicking
/// `MAX_NESTING_DEPTH` guard into a catchable `EvalError` (#2295), so every
/// caller here is protected against adversarially deep input by a real,
/// designed guard rather than an unrelated library's incidental default.
///
/// #2295: used by every call site in this file that parses genuinely
/// external text -- `parse_json_value` (`--argjson`/`--jsonargs`, which
/// since #2052 validates through `validate::validate_jq_lenient` and calls
/// this once, with no retry),
/// `parse_json_stream_strict` (the primary `--slurp`/`--slurpfile`
/// document-input path; since #5608 through the materializer's own nesting
/// check alone, with no delimiter walk -- see [`Delimiters::SerdeValidated`]),
/// and the `--seq` per-record materializer. Before
/// #2295 only `parse_json_stream`'s `find_json_values` fallback used this;
/// every other caller reached a since-removed bare, panicking version
/// directly (`crate::cli::output::json_bytes_to_owned_value`, now dead code with
/// no remaining callers -- deleted rather than left unused),
/// protected only incidentally by whichever upstream validator happened to
/// run first (`serde_json`'s own default 128-deep recursion limit, or
/// `validate::validate`'s own designed guard for `--seq`) -- fragile if
/// that upstream step were ever skipped, relaxed, or its own limit changed
/// independently of this one.
pub(crate) fn json_bytes_to_owned_value_checked(
    bytes: &[u8],
) -> core::result::Result<OwnedValue, EvalError> {
    json_document_to_owned_value_checked(bytes, None)
}

/// [`json_bytes_to_owned_value_checked`] for a document of an input stream, which jq's parser
/// first holds to its depth limit (#5497): `at` is the position jq's message names for the
/// document's first byte, asked only when the limit refuses it. `None` applies no such limit,
/// as jq's streaming parser applies none (`--stream`).
fn json_document_to_owned_value_checked(
    bytes: &[u8],
    at: Option<&dyn Fn() -> (usize, usize)>,
) -> core::result::Result<OwnedValue, EvalError> {
    json_document_to_owned_value(bytes, at, Delimiters::Walk)
}

/// A document of `bytes` that no [`JsonIndex`] can hold (4 GiB or more, #7425), read into a tree
/// without one.
///
/// jq's one-pass reader of plain RFC 8259 text ([`jq::parse_plain`]) builds what it accepts as the
/// indexed route does, and nearly every large document is such text. What it declines is either a
/// fault jq's parser meets (its depth limit included), returned as the decode failure the indexed
/// route returns for a malformed document, so a caller words it as it words that one; or text jq
/// reads that only the indexed route reads (a repeated key, a lone low surrogate escape, `nan`,
/// nesting past 128 levels), refused with a resource-limit error, a divergence recorded in
/// `docs/compliance/jq/limitations.md`.
pub(super) fn unindexable_document_value(
    bytes: &[u8],
) -> core::result::Result<OwnedValue, EvalError> {
    if let Some(value) = core::str::from_utf8(bytes).ok().and_then(jq::parse_plain) {
        return Ok(value);
    }
    if jq::jq_stream_fault([bytes], 1, 0).is_some() {
        return Err(EvalError::malformed_json_text(bytes));
    }
    Err(EvalError::resource_limit(format!(
        "{}, and the document is not plain JSON, which is all that is read without an index",
        jq::index_ceiling_message(bytes.len())
    )))
}

/// How [`json_document_to_owned_value`] establishes that the delimiters of `bytes` are in place
/// before it builds a value.
#[derive(Clone, Copy)]
enum Delimiters {
    /// Walk them through the index's cursor (and hold the walk to the nesting ceiling): the text
    /// has not been through a parser that checked its grammar.
    Walk,
    /// `serde_json` has already accepted exactly this span as a whole value (#5608), so every
    /// comma and colon is in place and a second traversal of the document could only repeat that
    /// answer. The nesting ceiling the walk enforced is kept by the materializer's own check
    /// ([`generic_to_owned_checked`], #2299) rather than left to `serde_json`'s recursion limit.
    SerdeValidated,
}

/// [`json_document_to_owned_value_checked`], with how the delimiters are established chosen by
/// the caller.
fn json_document_to_owned_value(
    bytes: &[u8],
    at: Option<&dyn Fn() -> (usize, usize)>,
    delimiters: Delimiters,
) -> core::result::Result<OwnedValue, EvalError> {
    // #7537: a document of 4 GiB or more is indexed unless it holds more than 2^31 values.
    // Every shorter one is built in place (`JsonIndex::try_build`).
    let index = if JsonIndex::can_index(bytes.len()) {
        JsonIndex::build(bytes)
    } else if let Some(index) = JsonIndex::try_build(bytes) {
        index
    } else {
        return unindexable_document_value(bytes);
    };
    if let Some(at) = at {
        if let Some(message) =
            jq::jq_input_depth_fault(bytes, index.bp(), jq::InputSource::Stream, at)
        {
            return Err(EvalError::new(message));
        }
    }
    let cursor = index.root(bytes);
    if let Delimiters::Walk = delimiters {
        validate_json_delimiters(&cursor, 0)?;
    }
    // `bytes` is often a temporary (an `--argjson` string, a `--seq` record),
    // so each NaN gets an identity of its own rather than its address (#3309).
    let value = match delimiters {
        Delimiters::Walk => {
            generic_to_owned::<JqSemantics, _>(&cursor.value())?.with_fresh_nan_instances(bytes)
        }
        Delimiters::SerdeValidated => serde_validated_value(&cursor, bytes)?,
    };
    Ok(value)
}

/// The value of the document `cursor` is at, for text `serde_json` has accepted as a whole value
/// ([`Delimiters::SerdeValidated`]); `bytes` is the document's own text. The one definition of
/// that conversion, for a document indexed on its own and for one read through a
/// [`LazyBatch`]'s index (#5854).
pub(super) fn serde_validated_value<W: AsRef<[u64]> + Clone>(
    cursor: &JsonCursor<'_, W>,
    bytes: &[u8],
) -> core::result::Result<OwnedValue, EvalError> {
    Ok(
        generic_to_owned_checked::<JqSemantics, _>(&cursor.value())?
            .with_fresh_nan_instances(bytes),
    )
}

/// [`json_document_to_owned_value_checked`] for the document `bytes` found at `text[offset]`,
/// `text` being the text `origin` places (#5497).
pub(super) fn stream_document_checked(
    bytes: &[u8],
    origin: Option<StreamOrigin<'_>>,
    text: &[u8],
    offset: usize,
) -> core::result::Result<OwnedValue, EvalError> {
    stream_document(bytes, origin, text, offset, Delimiters::Walk)
}

/// [`stream_document_checked`] for a span `serde_json` has just accepted as a whole value
/// ([`parse_json_stream_strict`]): see [`Delimiters::SerdeValidated`] (#5608). The splitter's
/// fallback spans have not been through `serde_json` and keep the walk.
pub(super) fn stream_document_validated(
    bytes: &[u8],
    origin: Option<StreamOrigin<'_>>,
    text: &[u8],
    offset: usize,
) -> core::result::Result<OwnedValue, EvalError> {
    stream_document(bytes, origin, text, offset, Delimiters::SerdeValidated)
}

fn stream_document(
    bytes: &[u8],
    origin: Option<StreamOrigin<'_>>,
    text: &[u8],
    offset: usize,
    delimiters: Delimiters,
) -> core::result::Result<OwnedValue, EvalError> {
    match origin {
        Some(origin) => {
            json_document_to_owned_value(bytes, Some(&|| origin.position(text, offset)), delimiters)
        }
        None => json_document_to_owned_value(bytes, None, delimiters),
    }
}
