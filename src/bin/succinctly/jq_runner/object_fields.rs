//! An object's fields as the printer writes them: repeated keys collapsed, keys and strings escaped.

use super::*;

/// One object field, recorded on the single walk `print_json` makes over
/// the field list (#1385).
///
/// Holds BP positions rather than whole `JsonCursor`s. A cursor is 32 bytes
/// of which 24 -- its `text` slice and its `&JsonIndex` -- are identical for
/// every field in the document, so a pair of them per field was storing the
/// same two pointers over and over. Hoisting them to `Frame` and keeping
/// only the two `bp_pos` takes the buffer from 88 bytes per field to 40:
/// on a 10 MB document with a 54K-field object it is the difference between
/// +6.0 MB and +2.7 MB of peak RSS, and on a 1M-field object between
/// +100 MB and +45 MB.
#[derive(Clone, Copy)]
pub(super) struct PreparedField {
    /// BP position of the key cursor.
    pub(super) key_bp: usize,
    /// BP position of the value cursor.
    pub(super) value_bp: usize,
    /// The value cursor's own `text_position()`, if the #1643 delimiter
    /// check already resolved one -- `usize::MAX` otherwise (a sentinel
    /// rather than `Option<usize>` for the same reason this struct hoists
    /// `text`/`index` into `Frame` above: an `Option<usize>` doubles this
    /// field's size to 16 bytes on a type with no spare bit pattern to
    /// exploit, which the same 1M-field-object memory math this struct's
    /// own doc comment cites would double again. The write loop passes it
    /// to `print_json` as `known_text_pos` so that recursive call doesn't
    /// redo the same rank/select lookup the check already paid for.
    pub(super) value_start: usize,
    /// Byte offset of the key's raw source span in `Frame::text`, quotes
    /// included. Stored as `(offset, len)` rather than `&'a [u8]` so the
    /// shared `Vec<PreparedField>` scratch buffer is lifetime-free and can
    /// be reused across documents in NDJSON / multi-document streams.
    pub(super) raw_start: usize,
    /// Byte length of the key's raw source span, quotes included.
    pub(super) raw_len: usize,
    /// Whether that span contains a backslash escape.
    pub(super) escaped: bool,
    /// Whether that span contains a raw DEL byte (`0x7f`) -- #2591: legal
    /// unescaped in JSON source, but jq's own escape table still escapes it
    /// on output, unlike a plain backslash-free span otherwise. This file is
    /// jq mode only (`succinctly yq` has its own separate runner), but it is
    /// *not* jq-convention only: `--preserve-input`/`SUCCINCTLY_PRESERVE_INPUT=1`
    /// make this same runner select `JsonConvention::JqPreserveInput`, and
    /// key escaping must agree with whatever the value side does -- so
    /// `write_object_key` gates this on the active `JsonConvention` exactly
    /// like `write_json_string_pretty`'s twin fix in `src/json/light.rs`,
    /// not unconditionally: `JsonConvention::uses_jq_escape_table()`, not
    /// `preserves_source_values()` (#2985 -- the two happened to agree
    /// before `JqPreserveInput` existed, but that convention preserves
    /// source *values* while still using jq's own escape table).
    pub(super) has_del: bool,
}

impl PreparedField {
    #[inline]
    pub(super) fn raw<'a>(&self, text: &'a [u8]) -> &'a [u8] {
        &text[self.raw_start..self.raw_start + self.raw_len]
    }
}

/// The `(text, index)` pair every cursor in one document shares, hoisted out
/// of [`PreparedField`] so it is stored once instead of twice per field.
pub(super) struct Frame<'a, W> {
    pub(super) text: &'a [u8],
    pub(super) index: &'a succinctly::json::JsonIndex<W>,
}

impl<'a, W: Clone + AsRef<[u64]>> Frame<'a, W> {
    #[inline]
    pub(super) fn cursor(&self, bp: usize) -> JsonCursor<'a, W> {
        JsonCursor::from_bp_position(self.index, self.text, bp)
    }
}

/// Whether any two key spans *may* be byte-identical.
///
/// Small objects -- nearly every object in a real document -- take the
/// pairwise branch, which allocates nothing. Above the threshold the
/// pairwise loop is quadratic, so the wide case takes one 64-bit hash per
/// key and asks [`any_hash_repeats`] (#4169), which sorts them and looks for
/// an adjacent pair -- within its prefilter's gate (128 to 2^21 keys) only
/// the hashes its bitset could not clear, so the 17-127-key objects between
/// this pairwise branch and that gate still sort every hash.
///
/// It sorts *hashes*, not the spans it used to (#1514). Sorting `&[u8]`
/// meant every comparison chased a pointer into a random offset of the
/// document text, which cost 59-85 ns per key on a 10 MB document with a
/// wide root object. Sorting `u64`s compares registers over one contiguous
/// array, half the width of the fat pointers it replaces.
///
/// An open-addressed table was tried here and is *not* what shipped: it
/// beat the sort on an M4 Pro and lost to it by 24% on a 7950X at 100 MB,
/// where 7.1M keys make the table 134 MB against 32 MB of L3 per CCD. A
/// sort streams; a table does not. See `docs/plan/jq-duplicate-key-collapse.md`.
///
/// The answer above the threshold is conservative: two distinct keys
/// sharing a 64-bit hash report `true`. [`collapse_duplicate_fields`]
/// resolves it on the keys themselves and keeps every field when nothing
/// actually collapsed, so a collision costs one exact pass.
fn spans_repeat(prepared: &[PreparedField], text: &[u8]) -> bool {
    if prepared.len() <= PAIRWISE_SPAN_SCAN_LIMIT {
        let mut marks = [0u64; PAIRWISE_SPAN_SCAN_LIMIT];
        for (slot, field) in marks.iter_mut().zip(prepared) {
            *slot = key_span_fingerprint(field.raw(text));
        }
        return (0..prepared.len()).any(|i| {
            ((i + 1)..prepared.len())
                .any(|j| marks[i] == marks[j] && prepared[i].raw(text) == prepared[j].raw(text))
        });
    }
    any_hash_repeats(
        prepared
            .iter()
            .map(|field| key_hash(field.raw(text)))
            .collect(),
    )
}

/// jq's duplicate-key rule over an object's already-walked fields (#1385):
/// a repeated key collapses to its *first* position holding its *last*
/// value.
///
/// Collapses `prepared` in place and returns how many fields it keeps, at
/// its front: all of them when no key repeats, which lets the caller print
/// straight from the list it already has.
///
/// Keys compare by raw source span while nothing is escaped -- two
/// escape-free spans are equal exactly when their decoded values are. A
/// document that escapes any key falls back to comparing decoded strings, so
/// `{"a\/b":1,"a/b":2}` still collapses even though its two spans differ.
///
/// Linear in the field count: the surviving slot for each key comes from a
/// `HashMap`, never from scanning the keys accepted so far. Scanning made a
/// single duplicate in a 100K-field object take 8.5 s where not collapsing
/// at all took 0.02 s and real jq took 0.03 s.
///
/// Only the keys whose [`collapse_key_hash`] another key shares are decoded
/// and mapped, and the fields are compacted where they lie (#7311). Every
/// other key occurs once, so its field keeps its place as it stands.
/// Decoding every key into a list, mapping them all, and copying the fields
/// into a second list made one repeat in a 100 MB object of 7.1 M keys hold
/// all three at once, beside the field list itself.
///
/// `Err` is a malformed value under an earlier occurrence of a key (#7427):
/// the printer writes every value it keeps, and jq parsed the one it drops.
pub(super) fn collapse_duplicate_fields(
    prepared: &mut [PreparedField],
    frame: &Frame<'_, impl Clone + AsRef<[u64]>>,
) -> Result<usize, EvalError> {
    if prepared.len() < 2 {
        return Ok(prepared.len());
    }
    let any_escaped = prepared.iter().any(|field| field.escaped);
    if !any_escaped && !spans_repeat(prepared, frame.text) {
        return Ok(prepared.len());
    }
    collapse_repeated_fields(prepared, frame)
}

/// [`collapse_duplicate_fields`] past its gate: an object whose spans may
/// repeat, or that escapes a key.
///
/// Out of line and cold, as the JSON writer's own collapse walk is
/// (`plan_repeats` in `src/jq/document.rs` says what keeping them in line
/// cost, #7311), so the printer every value recurses through does not carry
/// it.
#[cold]
#[inline(never)]
fn collapse_repeated_fields<'a>(
    prepared: &mut [PreparedField],
    frame: &Frame<'a, impl Clone + AsRef<[u64]>>,
) -> Result<usize, EvalError> {
    let shared = shared_key_hashes(
        prepared
            .iter()
            .filter_map(|field| collapse_key_hash(field, frame))
            .collect(),
    );
    if shared.is_empty() {
        return Ok(prepared.len());
    }

    let mut slot_of: HashMap<PreparedCow<'a, str>, usize> = HashMap::new();
    let mut kept = 0usize;
    for i in 0..prepared.len() {
        let field = prepared[i];
        // A key that does not decode has no name to collapse on, so it is
        // kept where it stands. Skipping it instead deleted the field from
        // the output entirely -- `{"a\q":1,"b":2}` printed as `{"b":2}`
        // (#1385 review); the write loop still has its raw span and echoes
        // it verbatim, which is what this printer did before #1385.
        let name = collapse_key_hash(&field, frame)
            .filter(|hash| shared.binary_search(hash).is_ok())
            .and_then(|_| collapse_key_name(&field, frame));
        if let Some(name) = name {
            match slot_of.entry(name) {
                // A later occurrence: its key's first slot takes this field,
                // once the value it shadows has been read (#7427).
                Entry::Occupied(slot) => {
                    let shadowed = &mut prepared[*slot.get()];
                    validate_cursor::<JqSemantics, _>(&frame.cursor(shadowed.value_bp))?;
                    *shadowed = field;
                    continue;
                }
                Entry::Vacant(slot) => {
                    slot.insert(kept);
                }
            }
        }
        prepared[kept] = field;
        kept += 1;
    }
    Ok(kept)
}

/// A key's decoded spelling, or `None` when it will not decode.
fn collapse_key_name<'a>(
    field: &PreparedField,
    frame: &Frame<'a, impl Clone + AsRef<[u64]>>,
) -> Option<PreparedCow<'a, str>> {
    if !field.escaped {
        // An escape-free span between its quotes is the decoded key.
        let raw = field.raw(frame.text);
        let inner = raw.get(1..raw.len().checked_sub(1)?)?;
        if let Ok(name) = std::str::from_utf8(inner) {
            return Some(PreparedCow::Borrowed(name));
        }
    }
    match frame.cursor(field.key_bp).value() {
        StandardJson::String(k) => k.as_str().ok(),
        _ => None, // patchcov: coverage tolerate-line reason="unreachable: print_json raises on a key that is not a string before it collapses the object's fields (#1194, #7311)"
    }
}

/// The hash [`collapse_duplicate_fields`] compares a key under, which two
/// keys share whenever they decode to the same string: the escape-free span
/// between its quotes is hashed as it stands, and only an escaped key is
/// decoded first. `None` for a key that will not decode.
fn collapse_key_hash(
    field: &PreparedField,
    frame: &Frame<'_, impl Clone + AsRef<[u64]>>,
) -> Option<u64> {
    collapse_key_name(field, frame).map(|name| key_hash(name.as_bytes()))
}

/// Write one object key and its colon, honouring `-a`/`--ascii-output`.
///
/// Shared by the compact and pretty loops, which differ only in what
/// `space_after_colon` holds. The escape-free span goes out verbatim -- that
/// is the zero-copy path this printer exists for -- and a key that will not
/// decode falls back to echoing its raw span rather than vanishing.
pub(super) fn write_object_key<Out: Write, W: Clone + AsRef<[u64]>>(
    out: &mut Out,
    frame: &Frame<'_, W>,
    field: &PreparedField,
    config: &OutputConfig,
    space_after_colon: &str,
) -> Result<()> {
    // A key that is not a string is not a key: the document is malformed and
    // only bracket-matching let it through (`{invalid: 1}`, `{123: 1}`).
    //
    // This used to `return Ok(())`, skipping the `:` below as well while the
    // caller went on to print the value -- so `{invalid: 1}` came out as
    // `{1}`, which no JSON parser can read, at exit 0 (#1194). Emitting
    // unparseable output is strictly worse than the silent drop it was
    // reasoned about as; raise instead.
    let StandardJson::String(key) = frame.cursor(field.key_bp).value() else {
        return Err(MalformedJsonError::new(EvalError::malformed_json_text(frame.text)).into());
    };
    let raw = field.raw(frame.text);
    if config.sort_keys
        && (field.escaped || std::str::from_utf8(raw).is_err())
        && key.as_str().is_err()
    {
        let inner = raw.get(1..raw.len().saturating_sub(1)).unwrap_or(raw);
        let fallback = String::from_utf8_lossy(inner);
        write_json_string_escaped(out, &fallback, config.ascii_output)?;
    } else {
        write_json_string_zero_copy(out, raw, field.escaped, field.has_del, key, config)?;
    }
    out.write_all(if space_after_colon.is_empty() {
        b":"
    } else {
        b": "
    })?;
    Ok(())
}

/// Writes a JSON string under `config`'s escaping convention, taking the
/// zero-copy fast path when the source span needs no re-encoding.
///
/// `raw`/`escaped`/`has_del` are `s.raw_and_escaped()`'s own answer, taken as
/// separate parameters (rather than recomputed here from `s`) because
/// `write_object_key`'s caller already has to consult them a second time
/// earlier, for duplicate-key collapse (#1385) -- rescanning here would pay
/// for that a third time. Every other caller has nothing else to hoist them
/// for and just passes `s.raw_and_escaped()` straight through.
///
/// #2591/#2592: a raw DEL byte is the one extra case the zero-copy path
/// cannot take under jq's own escape convention -- `0x7f` is legal
/// unescaped JSON source, but jq's escape table still re-encodes it to
/// `\u007f` on output. Shared by four call sites (this one plus three
/// sibling ones in `print_json`/`keys_unsorted`, #2592) that used to each
/// hand-roll this gate-and-branch shape independently.
///
/// #2985: the gate is keyed on the escape-table axis, not the preserve axis
/// -- `--preserve-input` must not turn off jq's own DEL escaping (#2209).
/// #2874 translated this gate behaviour-preservingly from `config.jq_compat`
/// to `!preserves_source_values()`, which happened to agree with
/// `uses_jq_escape_table()` for the two conventions that existed then
/// (`Preserve`/`JqCompat`) but diverges now that `JqPreserveInput` sits
/// between them: it preserves source *values* (#2209) but still uses jq's
/// escape table. Real jq 1.7.1 escapes a raw DEL on every route
/// (`-c`/`-S`/pretty/`-a`/`-s`/`-C`) under `--preserve-input`; before this
/// fix, only the non-zero-copy routes (`-a`/`-s`/`-C`, which go through
/// `escape_json_body`'s own already-correct `uses_jq_escape_table()` check)
/// agreed with it.
/// Bridge a `std::io::Write` sink to `core::fmt::Write` so jq's single-definition
/// string escapers (`write_json_body_jq` / `write_json_body_jq_ascii`) stream
/// directly into `out` without allocating an intermediate `String`.
struct IoFmtWriter<'a, Out: Write> {
    pub(super) out: &'a mut Out,
    pub(super) err: Option<std::io::Error>,
}

impl<Out: Write> core::fmt::Write for IoFmtWriter<'_, Out> {
    #[inline]
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        if let Err(e) = self.out.write_all(s.as_bytes()) {
            self.err = Some(e);
            return Err(core::fmt::Error);
        }
        Ok(())
    }
}

#[cold]
#[inline(never)]
fn validate_raw_utf8_strict(raw: &[u8]) -> Result<()> {
    if std::str::from_utf8(raw).is_err() {
        return Err(MalformedJsonError::new(EvalError::decode_failure(
            succinctly::json::light::JsonError::InvalidUtf8.message(),
        ))
        .into());
    }
    Ok(())
}

#[cold]
#[inline(never)]
pub(super) fn decode_failure_malformed(msg: &'static str) -> anyhow::Error {
    MalformedJsonError::new(EvalError::decode_failure(msg)).into()
}

/// Stream a JSON-escaped string (with surrounding `"..."`) directly into `out`
/// with zero intermediate heap allocations.
#[inline]
pub(super) fn write_json_string_escaped<Out: Write>(
    out: &mut Out,
    s: &str,
    ascii_output: bool,
) -> std::io::Result<()> {
    out.write_all(b"\"")?;
    let mut adapter = IoFmtWriter { out, err: None };
    let res = if ascii_output {
        write_json_body_jq_ascii(&mut adapter, s)
    } else {
        write_json_body_jq(&mut adapter, s)
    };
    if let Some(e) = adapter.err {
        return Err(e);
    }
    debug_assert!(res.is_ok());
    out.write_all(b"\"")
}

pub(super) fn write_json_string_zero_copy<Out: Write>(
    out: &mut Out,
    raw: &[u8],
    escaped: bool,
    has_del: bool,
    s: JsonString<'_>,
    config: &OutputConfig,
) -> Result<()> {
    if !(config.ascii_output || escaped || has_del && config.convention.uses_jq_escape_table()) {
        if config.sort_keys | config.color_output {
            validate_raw_utf8_strict(raw)?;
        }
        out.write_all(raw)?;
    } else {
        match s.as_str() {
            Ok(decoded) => write_json_string_escaped(out, &decoded, config.ascii_output)?,
            Err(e) if config.sort_keys || config.color_output || config.ascii_output => {
                return Err(decode_failure_malformed(e.message()));
            }
            Err(_) => out.write_all(raw)?,
        }
    }
    Ok(())
}

/// Trim leading and trailing ASCII whitespace from a byte slice.
///
/// Equivalent to `<[u8]>::trim_ascii` (stable since 1.80).
pub(super) fn trim_ascii_ws(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |p| p + 1);
    &bytes[start..end]
}
