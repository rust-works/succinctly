//! Parsing input bytes into values, for each input format.

use super::*;

/// Materializes a `DocumentValue` into an `OwnedValue` the same way
/// `eval_generic::to_owned` does, except every number collapses straight to
/// `Int`/`Float` in this single walk rather than boxing a `NumberLiteral`
/// first. Real yq's own `--input-format json` path never preserves a
/// JSON-sourced number's exact spelling regardless of whether the filter
/// touches it (#978) -- unlike YAML input (#918, correctly preserved) --
/// so this used to be a second full pass here, `canonicalize_json_numbers`,
/// over `to_owned`'s own already-materialized tree (rebuilding every
/// `Array`/`Object` a second time, even subtrees with no numbers at all,
/// just to strip the spelling `to_owned` had just boxed) (#999).
///
/// Kept local to this file rather than added to the shared
/// `eval_generic`/`jq` library, which `to_owned` and every other
/// `DocumentValue` materializer there live in and stay
/// format/tool-agnostic: this is a yq-CLI-specific, `--input-format json`-
/// specific oracle quirk (matching real yq's own number handling, not a
/// property of JSON or of this evaluator in general), and the library's own
/// `to_owned_at_depth` is also called from its internal recursion (YAML
/// explicit-tag resolution), which must keep preserving a document's own
/// number spelling unconditionally -- a `pub`, `DocumentValue`-generic
/// twin living in the library next to it would be reachable (with no
/// compiler guard) by a future YAML or `succinctly jq` call site, silently
/// reintroducing the #918 bug this project was built to avoid (#999
/// review). `OwnedValue::from_number_literal_plain` is the one small,
/// clearly-scoped primitive the library exports for this -- everything
/// else about the walk stays here, matching where `canonicalize_json_numbers`
/// always lived before this fix, just fused into one pass instead of two.
///
/// Returns `Err` when two colliding decode-failure keys (#1642/#1738) would
/// otherwise silently overwrite one another in the same object -- see
/// `eval_generic::to_owned_at_depth`'s identical guard, which this function
/// now shares via [`resolve_display_key`] rather than the hand-rolled
/// `key_display_string` call it used to make (#1738: that gap meant this,
/// the `--input-format json` bridge, was the one materializer PR #1672 never
/// reached).
///
/// Also raises on a #1194/#1677 structurally malformed document (a bare
/// non-string key, an unpaired trailing member, a missing/doubled `,`/`:`,
/// or a value token the semi-index couldn't classify) -- #1975 found this
/// function missing every one of `to_owned_at_depth`'s checks for these,
/// despite this doc comment's own "mirrors ... exactly" claim above.
///
/// Also raises on a trailing stray `,` after a real last child (`[1,]`,
/// `{"a":1,}`, #2243) -- #2262 found this function still missing that
/// check (and #2211's sibling `container_gap_ok` check for a stray `,`
/// with *zero* real children, `[,]`/`{,}`) after #1975 gave it #1677's
/// delimiter check but predates #2211/#2243 landing. Confirmed live and
/// CLI-reachable through `--slurp`/`--eval-all`/`--inplace
/// --input-format json` (this function's only callers):
/// `echo '[1,]' | succinctly yq --slurp --input-format json -o json '.[0]'`
/// used to exit 0 with `1`, where real yq rejects it.
///
/// `eval_generic::to_owned_at_depth` had the identical shape at every level
/// before #2358 closed it there by threading each recursive call's
/// already-resolved child cursor through as the next level's container
/// cursor; #2403 applied the same fix here for every *nested* container.
/// #2781 closed the one case #2403 left: the *true top level* was believed
/// to have no cursor for the container itself to close `[,]`/`{,}` with, but
/// that premise was false -- `parse_input`'s JSON arm already holds the root
/// cursor when it calls this function, it simply was not being passed down.
/// `cursor` is a bare reference, not an `Option`, unlike its
/// `eval_generic::to_owned_at_depth` sibling (which still has genuine `None`
/// callers -- `to_owned`'s own top-level entry point among them): every call
/// site in this file, `parse_input` and every recursive call this function
/// makes for a child alike, always has one now.
pub(super) fn to_owned_canonicalizing_numbers_at_depth<V: DocumentValue>(
    value: &V,
    cursor: &V::Cursor,
    depth: usize,
) -> Result<OwnedValue, EvalError> {
    // `check_nesting_depth` (256, matching `eval_generic::to_owned_at_depth`
    // exactly), not `assert_value_tree_depth` (384) -- this walks a
    // `DocumentCursor`-backed `V` directly, the same recursion shape
    // `to_owned_at_depth` guards with the tighter limit, not the looser
    // guard the old two-pass code used for its *second* pass over an
    // already-materialized `OwnedValue` tree (#999 review: reusing the
    // looser guard here would have quietly raised the effective limit for
    // `--input-format json` documents from 256 to 384, since this is now
    // the only pass -- there's no first, 256-guarded `to_owned` call ahead
    // of it anymore to bind the real ceiling).
    //
    // #2282: `check_nesting_depth`, the catchable sibling of
    // `assert_nesting_depth` (#1818), not the panicking guard itself --
    // this function's only non-recursive caller (`parse_input`'s JSON arm,
    // #2781) sits ahead of any user filter evaluation, parsing raw external
    // JSON text for `--slurp`/
    // `--eval-all`/`--inplace`. That's CLI-level input parsing, not the
    // evaluator's own hot recursion over an already-parsed value -- the
    // same distinction `jq_runner/json_checks.rs`'s `json_bytes_to_owned_value_checked`
    // (#1818) already draws for jq mode's own analogous pre-filter parse
    // path, converting an identical panic into a catchable error there for
    // the identical reason. `--slurp`/`--inplace` never reach this call at
    // all (their own M2-fallback `parse_input_m2_parity` pre-check, #2276,
    // rejects nesting past 128 first); `--eval-all` has no such pre-check
    // and was, before this fix, the one remaining path where 257+ levels
    // of JSON nesting reached this line and panicked (exit 101) instead of
    // reporting a clean, catchable error (exit 1) -- confirmed live,
    // `succinctly yq --eval-all --input-format json` on 300 levels of
    // `[...]` nesting used to panic here.
    // A container is held to the ceiling, a scalar is not (#6618), as `eval_generic::to_owned_at_depth`
    // holds them: 256 containers around a scalar read, the 257th is refused.
    Ok(if let Some(fields) = value.as_object() {
        check_nesting_depth(depth)?;
        let mut map = ObjectBuilder::new();
        let mut guard = DisplayKeyGuard::default();
        let mut f = fields;
        let mut is_first = true;
        // #2262: the last real field's own cursor, retained past the loop
        // so the trailing-gap check below (a stray `,` *after* a real last
        // field, `{"a":1,}`) has something to check from -- mirrors
        // `eval_generic::to_owned_cursor_at_depth`'s own `last_field`
        // (#2243).
        let mut last_field: Option<V::Cursor> = None;
        while let Some((key_cursor, value_cursor, rest)) = f.uncons_cursors() {
            // #1803/#8350: `checked_cursors_key` -- the key resolution
            // (#1642/#1194) and the `,`/`:` delimiter checks (#1677) as one
            // shared definition, without building `DocumentField`. It is the
            // walk that has fallen behind twice: #1975 found it dropping
            // undecodable keys *and* missing the delimiter checks its
            // `eval_generic::to_owned_at_depth` sibling had always had, so
            // `--input-format json --slurp`/`--eval-all`/`--inplace` (the
            // only callers of `parse_input`, hence of this function)
            // silently accepted `{"a" 1, "b": 2}` when every other route
            // into the evaluator correctly raised.
            let key_value = key_cursor.value();
            let field_value = value_cursor.value();
            let key = checked_cursors_key::<YqSemantics, _, _>(
                &key_value,
                &key_cursor,
                Some(&field_value),
                &value_cursor,
                &f,
                map.map(),
                &mut guard,
                is_first,
            )?;
            map.note_key::<YqSemantics, _>(&key, &key_cursor);
            // yq keeps a repeated mapping key's earlier entry (ADR-0027, #1344).
            map.push::<YqSemantics>(
                key,
                to_owned_canonicalizing_numbers_at_depth(&field_value, &value_cursor, depth + 1)?,
            );
            last_field = Some(value_cursor);
            f = rest;
            is_first = false;
        }
        // #1975: the other half of the same gap -- an unpaired trailing
        // child (#1194) that `resolve_display_key`'s per-field loop above
        // never sees at all, matching `eval_generic::to_owned_at_depth`'s
        // identical post-loop check.
        if f.ends_unpaired() {
            return Err(f.malformed_member_error());
        }
        // #2403/#2781: `cursor` is always in hand now (see this function's
        // own doc comment above), so `tail_gap_ok` always takes its
        // `container_tail_gap_ok` arm here, closing #2211's `{,}` gap the
        // same way `eval_generic::to_owned_at_depth` does since #2358.
        tail_gap_ok(Some(cursor), last_field.as_ref(), b'}')?;
        OwnedValue::Object(map.finish())
    } else if let Some(elements) = value.as_array() {
        check_nesting_depth(depth)?;
        let mut items = Vec::new();
        let mut elems = elements;
        let mut is_first = true;
        // #2262: same reasoning as the object arm's own `last_field` above.
        let mut last_elem: Option<V::Cursor> = None;
        while let Some((elem_cursor, rest)) = elems.uncons_cursor() {
            // #1975: matches `eval_generic::to_owned_at_depth`'s array arm --
            // a missing/doubled `,` between elements was silently accepted
            // here too. `element_gap_ok` (`DocumentCursor`, #1597) rather
            // than re-deriving `text_position()`/`expected` inline, unlike
            // that sibling's own still-inline copy (pre-dates the
            // extraction).
            if !elem_cursor.element_gap_ok(is_first) {
                return Err(elem_cursor.malformed_delimiter_error());
            }
            items.push(to_owned_canonicalizing_numbers_at_depth(
                &elem_cursor.value(),
                &elem_cursor,
                depth + 1,
            )?);
            last_elem = Some(elem_cursor);
            elems = rest;
            is_first = false;
        }
        // #2403: same reasoning as the object arm's own check above.
        tail_gap_ok(Some(cursor), last_elem.as_ref(), b']')?;
        OwnedValue::array_from(items)
    } else if value.is_null() {
        OwnedValue::Null
    } else if let Some(b) = value.as_bool() {
        OwnedValue::Bool(b)
    } else if let Some(literal) = value.number_literal() {
        OwnedValue::from_number_literal_plain(&literal)
    } else if let Some(i) = value.as_i64() {
        // #999 review: unlike `as_f64` below (reached by a lenient
        // trailing-/leading-dot span like `5.`/`.5`, pinned by
        // `to_owned_canonicalizing_numbers_falls_back_to_as_f64_for_lenient_spans`; the
        // whole-valued one is the integer there since #6063),
        // this arm is unreachable for JSON specifically -- every lenient
        // span `is_valid_number_rejects_lenient_semi_index_spans`
        // (`json/validate.rs`) enumerates either succeeds via `as_f64` or
        // fails both (live-probed exhaustively: `1.2.3`, `1-2`, `1e`,
        // `1e+`, `-`, empty all materialize `null`, matching `to_owned`'s
        // own behavior for the same inputs). Kept for structural symmetry
        // with `to_owned_at_depth`, which this function otherwise mirrors
        // exactly -- a future `DocumentValue` implementor passed here
        // (there is none today; this function is private to this file)
        // could still reach it.
        OwnedValue::Int(i)
    } else if let Some(f) = value.as_f64() {
        // #2877: a lenient span with no preservable literal that still
        // reads as a *non-finite* number is one of jq's decNumber words
        // (`nan`, `NaN5`, `Infinity`, `-inf`), which `succinctly jq` now
        // admits and real yq's JSON decoder does not (`json: invalid
        // character a as null`, v4.53.3) -- and this materializer has
        // nowhere to put one anyway (a YAML `.nan`/`.inf` real yq then
        // cannot read back). Refused here, at the arm the words reach,
        // rather than by widening the JSON dispatchers' own mode-less
        // decision. A finite one (`+1`, `+.5`) is admitted, like the `007`
        // and `.5` this path already takes. An overflowing *literal*
        // (`1e400`) is the `number_literal` arm above and unchanged.
        if !f.is_finite() {
            return Err(EvalError::decode_failure("not a JSON number"));
        }
        // #6063: a whole-valued span (`5.`, `-0.`, `007.`) is the integer, as yq's JSON reader
        // answers it (`{"n":5.}` is `{"n":5}`), by the one rule the literal route shares
        // (`whole_float_as_int`, #3577): `9223372036854775808.` saturates to `i64::MAX`, `1e19`
        // stays a float. A fractional one (`.5`, `+.5`) stays a float.
        match succinctly::yaml::whole_float_as_int(f) {
            Some(i) => OwnedValue::Int(i),
            None => OwnedValue::Float(f),
        }
    } else if let Some(s) = value.as_str() {
        OwnedValue::String(s.into_owned().into())
    } else if let Some(reason) = value.string_decode_error() {
        // #1975: matches `eval_generic::to_owned_at_depth`'s identical arm
        // (#1247) -- `as_str` above answered `None`, but the value *is* a
        // string token whose bytes just don't decode. This function used to
        // fall all the way to the final `else` for this case, materializing
        // an undecodable string as `null` instead of raising.
        return Err(EvalError::decode_failure(reason));
    } else if value.is_error() {
        // #1975: matches `eval_generic::to_owned_at_depth`'s identical arm
        // (#1194) -- a structurally malformed value (`[xyz123]`, `[tru]`)
        // the semi-index accepted as a span but could not classify as any
        // JSON token. This function used to materialize it as `null`
        // instead of raising the semi-index's own, more specific message.
        // #2286: `decode_failure`, not `new` -- same uncatchable class as
        // every other `is_error()`/`StandardJson::Error` site this issue
        // fixed.
        return Err(EvalError::decode_failure(
            value
                .error_message()
                .unwrap_or("malformed value in document"),
        ));
    } else {
        // Matches `to_owned_at_depth`'s own final `else` arm (#1098) --
        // a genuinely unknown type no format implements today, unaffected
        // by number canonicalization.
        OwnedValue::Null
    })
}

/// The parse-time nesting-depth ceiling `YamlIndex`'s own parser enforces
/// (`src/yaml/parser.rs`'s `MAX_NESTING_DEPTH`) -- kept here as a
/// same-named literal rather than importing that private constant, since
/// this check's only job is parity with what the M2 fast path *would have*
/// rejected, not a shared source of truth the parser itself depends on.
const M2_PARSE_TIME_DEPTH_LIMIT: usize = 128;

/// #2276: whether `cursor`'s subtree nests to `limit` levels or deeper --
/// a pure BP-navigation walk (`first_child`/`next_sibling`/`is_container`,
/// never `.value()`) so it costs nothing beyond pointer-chasing, no scalar
/// decoding, for well-formed input. `depth` counts *containers only*
/// (`[`/`{`), matching `YamlIndex`'s own `enter_nested`, which is called
/// once per opened `[`/`{` and never for a leaf scalar -- a leaf never
/// itself constitutes a nesting level. `limit` also bounds this function's
/// own recursion depth (an early `true` return the moment
/// `depth >= limit`, before ever recursing further), so a large `limit`
/// argument is still safe -- the walk simply hasn't rejected yet by that
/// point, it never recurses *past* it.
///
/// Used by [`parse_input_m2_parity`] at `limit =
/// M2_PARSE_TIME_DEPTH_LIMIT`, for parity with `YamlIndex`'s own
/// parse-time rejection boundary (#2276): `--slurp`'s and `--inplace`'s
/// own DOM fallback (`parse_input`, reached exactly when their M2 fast
/// path declines JSON-sourced input) must reject nesting at least as
/// strictly as the M2 fast path it replaces did -- `YamlIndex::build`'s
/// own parser enforced `M2_PARSE_TIME_DEPTH_LIMIT` at *parse* time,
/// before this fallback existed for JSON input at all. Confirmed live:
/// 128 levels of plain `[...]` nesting is accepted (`nesting_depth`
/// reaches 127 on the innermost bracket, checked before incrementing),
/// only 129+ is rejected -- confirmed against the pre-#2276 binary
/// directly, not assumed from the constant's name alone.
///
/// `--eval-all` needs no equivalent pre-check: unlike `--slurp`/
/// `--inplace`, it never had an M2 fast path of its own to fall back
/// from, so there is no M2-parity boundary for it to match. Its own,
/// unrelated exposure to `to_owned_canonicalizing_numbers_at_depth`'s
/// nesting-depth guard is fixed at the guard itself (#2282) -- see
/// `check_nesting_depth`'s call site in that function's own doc comment.
fn json_nested_past_depth_limit<W: AsRef<[u64]>>(
    cursor: JsonCursor<'_, W>,
    depth: usize,
    limit: usize,
) -> bool {
    if !cursor.is_container() {
        return false;
    }
    if depth >= limit {
        return true;
    }
    let mut child = cursor.first_child();
    while let Some(c) = child {
        if json_nested_past_depth_limit(c, depth + 1, limit) {
            return true;
        }
        child = c.next_sibling();
    }
    false
}

/// [`parse_input`], preceded by [`json_nested_past_depth_limit`]'s depth
/// check (at `M2_PARSE_TIME_DEPTH_LIMIT`) for JSON-sourced input -- see
/// that function's own doc comment for why. Used by `--slurp`'s and
/// `--inplace`'s own DOM-fallback call sites only -- `--eval-all` calls
/// plain [`parse_input`] directly (#2282: no M2-parity pre-check applies
/// to it).
///
/// The JSON arm builds its `JsonIndex` once and hands the root cursor on to
/// [`parse_json_input_from_cursor`] after the depth check, rather than
/// delegating to [`parse_input`] and building a second index of the same
/// bytes (#2296). The check still runs before any materialization, so the
/// message and exit code are unchanged.
pub(super) fn parse_input_m2_parity(
    bytes: &[u8],
    format: InputFormat,
    after_bom: bool,
) -> Result<Vec<OwnedValue>> {
    if format == InputFormat::Json {
        return parse_json_values(bytes, |value| {
            let index = JsonIndex::build(value);
            let cursor = index.root(value);
            if json_nested_past_depth_limit(cursor, 0, M2_PARSE_TIME_DEPTH_LIMIT) {
                anyhow::bail!(nesting_depth_exceeded_message(M2_PARSE_TIME_DEPTH_LIMIT));
            }
            or_pairing_grammar(value, parse_json_input_from_cursor(&cursor))
        });
    }
    parse_input(bytes, format, after_bom)
}

/// Reads every top-level value of a `-p json` input through `parse_value`, which reads one
/// (#2839): a stream of several values is several documents, and anything after a value that is
/// not itself a value is an error, where the single-value parse used to read the first value and
/// drop the rest. Fails before returning any value, as yq's `--eval-all` and `--inplace` do.
///
/// An input of at most one value goes to `parse_value` whole, so its errors are unchanged.
fn parse_json_values(
    bytes: &[u8],
    parse_value: impl Fn(&[u8]) -> Result<Vec<OwnedValue>>,
) -> Result<Vec<OwnedValue>> {
    let split = split_json_values(bytes);
    // With no value in front of it, only a stray separator is an error here (`,,1`, #8712): the
    // single-value parse would read past it.
    if let Some(at) = split.stopped_at {
        if !split.pieces.is_empty() || matches!(bytes[at], b',' | b':') {
            anyhow::bail!("YAML parse error: unexpected content at byte offset {at}");
        }
        // The cut stops at a `"` only for a string that never closes (a string inside a container
        // stops it at the container's own bracket). The single-value parse below reads such a string
        // as its text, where yq's decoder fails (`json: value of string unexpected end of JSON
        // input`), and `-i` would write that text over the file (#9188).
        if bytes[at] == b'"' {
            anyhow::bail!("YAML parse error: unclosed double quote starting at offset {at}");
        }
        // A byte that cannot begin a JSON value, a container, a token or a string (a vertical tab,
        // `(`, `]`, a non-ASCII byte): the single-value parse reads past some of them, and `-i`
        // would rewrite the file where yq refuses it (#9188). A token (`foo`, `1.2.3`) and an
        // unclosed container are left to it, which refuses them.
        if split.pieces.is_empty()
            && !(bytes[at].is_ascii_alphanumeric()
                || matches!(bytes[at], b'-' | b'+' | b'.' | b'{' | b'['))
        {
            anyhow::bail!("YAML parse error: unexpected content at byte offset {at}");
        }
    }
    if split.pieces.len() < 2 && !split.leads_with_separator(bytes) {
        return parse_value(bytes);
    }
    let mut values = Vec::with_capacity(split.pieces.len());
    for &(start, end) in &split.pieces {
        values.extend(parse_value(&bytes[start..end])?);
    }
    Ok(values)
}

/// Materialize a JSON document from its already-built root cursor -- the one
/// definition of what [`parse_input`]'s JSON arm does after indexing, shared
/// with [`parse_input_m2_parity`] so the two cannot drift (#2296).
fn parse_json_input_from_cursor<W: AsRef<[u64]> + Clone>(
    cursor: &JsonCursor<'_, W>,
) -> Result<Vec<OwnedValue>> {
    // #2781: pass the root cursor through rather than going via the
    // cursor-less `to_owned_canonicalizing_numbers` wrapper -- the
    // premise that "there is no cursor for the true top-level
    // container" was false at this call site all along; the root
    // cursor is already in hand here, it just was not threaded down.
    // Without it, `tail_gap_ok` falls back to `child_tail_gap_ok`,
    // which can only see a last child and so misses a stray `,` in
    // an empty top-level container (`[,]`/`{,}`) -- every *nested*
    // level already gets `Some(cursor)` (#2403) and closes the same
    // gap via `container_tail_gap_ok`.
    let value = to_owned_canonicalizing_numbers_at_depth(&cursor.value(), cursor, 0)
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    Ok(vec![value])
}

/// `strict`, or for a `-p json` value it refused, that value as yq's JSON reader pairs it
/// (#2883): `{"a":1 "b":2}`, `{"a" 1}` and `{"a":1,}` are objects to yq, and to the route that
/// streams a JSON input ([`build_json_sourced_streaming`]), so `-i` and `--eval-all` read them too.
/// What that grammar refuses keeps `strict`'s error, and so does a value it should not be given.
fn or_pairing_grammar(value: &[u8], strict: Result<Vec<OwnedValue>>) -> Result<Vec<OwnedValue>> {
    let Err(error) = strict else { return strict };
    // The grammar is YAML's too, and `-i` writes back what this returns.
    if !holds_only_json_tokens(value) {
        return Err(error);
    }
    // yq's reader stops at the last token, so blanks after it (`{"a" 1}` / `\t`) are no error.
    let end = value
        .iter()
        .rposition(|byte| !matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
        .map_or(0, |at| at + 1);
    let value = &value[..end];
    let Ok(index) = YamlIndex::build_json_sourced(value) else {
        return Err(error);
    };
    let root = index.root(value);
    let document = match root.value() {
        YamlValue::Sequence(docs) => match docs.uncons_cursor() {
            Some((document, rest)) if rest.is_empty() => document,
            _ => return Err(error),
        },
        _ => root,
    };
    match yaml_to_owned_value(document) {
        Ok(parsed) => Ok(vec![parsed]),
        Err(_) => Err(error),
    }
}

/// Whether `value` holds only JSON's own tokens: strings, `{}[],:`, blanks, `true`, `false`,
/// `null` and numbers. Anchors, aliases, tags, comments, `---` and bare words are all YAML that
/// yq's JSON reader refuses. An integer past `i64` is left out too: the reader would clamp it, and
/// `-i` would write another number.
fn holds_only_json_tokens(value: &[u8]) -> bool {
    let ends_word = |byte: &u8| b" \t\r\n{}[],:\"".contains(byte);
    let mut at = 0;
    while let Some(byte) = value.get(at) {
        if *byte == b'"' {
            at += 1;
            while value.get(at).is_some_and(|&byte| byte != b'"') {
                at += if value[at] == b'\\' { 2 } else { 1 };
            }
            at += 1;
        } else if ends_word(byte) {
            at += 1;
        } else {
            let rest = &value[at..];
            let len = rest.iter().position(ends_word).unwrap_or(rest.len());
            let word = &rest[..len];
            if !matches!(word, b"true" | b"false" | b"null") && !is_unclamped_json_number(word) {
                return false;
            }
            at += len;
        }
    }
    true
}

/// Whether `word` is a JSON number the reader does not clamp.
fn is_unclamped_json_number(word: &[u8]) -> bool {
    let Ok(word) = std::str::from_utf8(word) else {
        return false;
    };
    let unsigned = word.strip_prefix('-').unwrap_or(word);
    // The leading digit keeps out `inf`, `nan`, `+1` and `.5`, which `f64` would take. yq's reader
    // takes `-.5` but not `.5`: a `-` may be followed by a point and a digit.
    let leads_with_digit = unsigned.starts_with(|c: char| c.is_ascii_digit())
        || (unsigned.len() < word.len()
            && unsigned
                .strip_prefix('.')
                .is_some_and(|rest| rest.starts_with(|c: char| c.is_ascii_digit())));
    leads_with_digit
        && word.parse::<f64>().is_ok_and(f64::is_finite)
        && (word.contains(['.', 'e', 'E']) || word.parse::<i64>().is_ok())
}

/// Parse input bytes according to the specified format.
pub(super) fn parse_input(
    bytes: &[u8],
    format: InputFormat,
    after_bom: bool,
) -> Result<Vec<OwnedValue>> {
    parse_input_with_controls(bytes, format, after_bom, false)
}

pub(super) fn parse_input_with_controls(
    bytes: &[u8],
    format: InputFormat,
    after_bom: bool,
    controls_no_head: bool,
) -> Result<Vec<OwnedValue>> {
    match format {
        // A string format's bytes are the JSON string they decoded to (#6925); a props file's are
        // YAML by now, and are not read here.
        InputFormat::Json | InputFormat::Base64 | InputFormat::Uri => {
            parse_json_values(bytes, |value| {
                let index = JsonIndex::build(value);
                let parsed = parse_json_input_from_cursor(&index.root(value));
                // A string format's decoded text is not a `-p json` input.
                if format == InputFormat::Json {
                    or_pairing_grammar(value, parsed)
                } else {
                    parsed
                }
            })
        }
        InputFormat::Yaml
        | InputFormat::Auto
        | InputFormat::Props
        | InputFormat::Csv
        | InputFormat::Tsv
        | InputFormat::Ini
        | InputFormat::Xml
        | InputFormat::Toml
        | InputFormat::Kyaml => {
            // Parse as YAML (Auto defaults to YAML when no extension hint)
            parse_yaml_keeping_index(bytes, after_bom, controls_no_head, false)
                .map(|(values, ..)| values)
        }
    }
}

/// The YAML arm of [`parse_input_with_controls`]: every document of `bytes`, the index they
/// were read through, and optional per-document alias tables when `collect_aliases` is true.
pub(super) fn parse_yaml_keeping_index(
    bytes: &[u8],
    after_bom: bool,
    controls_no_head: bool,
    collect_aliases: bool,
) -> Result<(Vec<OwnedValue>, YamlIndex<Vec<u64>>, EaAliasTables)> {
    let mut index = build_yq_source_with_controls(bytes, after_bom, controls_no_head)
        .map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
    index.render_merges_through_aliases_only(); // #4987, see the stdin site
    note_synthesized_empty(&mut index); // #5008
    let root = index.root(bytes);
    let collect = collect_aliases && (index.has_aliases() || index.may_have_merge_keys(bytes));
    let mut tables = Vec::new();

    let values = match root.value() {
        YamlValue::Sequence(docs) => {
            let mut values = Vec::new();
            let mut rest = docs;
            while let Some((doc_cursor, next)) = rest.uncons_cursor() {
                let doc = yaml_to_owned_value(doc_cursor)?;
                if collect {
                    let groups = collect_alias_groups(doc_cursor);
                    let (merged, merged_mappings) =
                        succinctly::yaml::collect_merge_info(doc_cursor);
                    tables.push(
                        (!groups.is_empty() || !merged.is_empty() || !merged_mappings.is_empty())
                            .then(|| {
                                alias_identity::AliasTable::from_groups(groups)
                                    .with_merged(merged)
                                    .with_merged_mappings(merged_mappings)
                                    .with_pristine(doc.clone())
                            }),
                    );
                }
                values.push(doc);
                rest = next;
            }
            values
        }
        // Documents are always wrapped in a virtual root sequence, so
        // this is defensive; `root` itself is this single document's
        // cursor either way.
        _ => vec![yaml_to_owned_value(root)?],
    };
    Ok((values, index, tables))
}
