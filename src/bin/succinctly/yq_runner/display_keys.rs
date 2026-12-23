//! Checks of the mapping keys of a YAML document, as yq prints them, and its conversion to a value.

use super::*;

/// Raise if any mapping in `bytes` holds two keys whose *display* spellings
/// collide in a way an `IndexMap<String, _>` cannot represent (#1749),
/// without materializing a single value (#1349).
///
/// Since #2519 the cursor-native evaluator's own materializers raise on
/// such a collision themselves (`resolve_display_key` asks
/// `DocumentValue::display_key_kind`, which `YamlValue` overrides to flag a
/// complex key), so every `-i` filter that materializes the colliding
/// mapping already refuses without this walk. It stays for the filters that
/// lose the key *before* any display-keyed map is built:
/// `-i 'to_entries | from_entries'` turns both complex keys into the plain
/// string `""` (#222), `from_entries` then sees an ordinary duplicate and
/// keeps the last, and without this walk the merged document is written
/// back to the user's file (measured with the call stubbed out, #2519).
///
/// **This shares its classification with [`yaml_to_owned_value`] and must
/// keep doing so**: both call `resolve_display_key` rather than restating
/// the rule, so only the traversal is written twice.
/// `validate_yaml_display_keys_agrees_with_yaml_to_owned_value_1349` pins
/// that the two answer identically.
pub(super) fn validate_yaml_display_keys(bytes: &[u8], after_bom: bool) -> Result<()> {
    walk_yaml_display_keys(bytes, false, after_bom)
}

/// Refuse a `--inplace` rewrite of a document holding a *complex* mapping key
/// (#3463): `? [1]`, `? {a: 1}`, or a block-sequence key.
///
/// Every route writes such a key back under #222's display spelling `""`, so
/// the file would lose the key with exit 0 (`-i '.'` turned `? [1]\n: v` into
/// `"": v`). Real yq round-trips it. Writing the `? key` form is the real fix
/// and is not attempted here; refusing is the safe direction, the same one
/// #1349/#1749 took for a colliding pair. A single complex key is enough --
/// the collision guard above only sees two -- and the walk is the one
/// [`validate_yaml_display_keys`] runs, keyed on the same
/// `DocumentValue::display_key_kind` flag, so the two cannot disagree about
/// which keys are complex.
///
/// Refuses even a filter whose output omits the key (`-i '.b'`): proving that
/// would mean tracking each output's provenance, and ADR-0018 allows the
/// divergence where matching the reference would corrupt a write.
pub(super) fn refuse_yaml_complex_keys_for_inplace(
    bytes: &[u8],
    file_path: &str,
    after_bom: bool,
) -> Result<()> {
    walk_yaml_display_keys(bytes, true, after_bom).map_err(|e| {
        if e.downcast_ref::<ComplexKeyRefusal>().is_some() {
            anyhow::anyhow!(
                "refusing to rewrite {file_path} in place: it has a complex mapping key \
                 (`? ...`), which would be written back as \"\" and lose the key"
            )
        } else {
            e
        }
    })
}

/// Whether `raw`, the text of a transcoded input, holds what may be a comment in its format. A
/// comment marker inside a string counts too.
pub(super) fn may_hold_comment(input: TranscodedInput, raw: &[u8]) -> bool {
    let holds = |markers: &[u8]| raw.iter().any(|b| markers.contains(b));
    match input {
        TranscodedInput::Xml => raw.windows(4).any(|w| w == b"<!--"),
        TranscodedInput::Toml => holds(b"#"),
        TranscodedInput::Props => holds(b"#!"),
        // yq drops an INI file's comments itself.
        TranscodedInput::Ini
        | TranscodedInput::Base64
        | TranscodedInput::Uri
        | TranscodedInput::Csv
        | TranscodedInput::Tsv => false,
    }
}

/// Marker for [`refuse_yaml_complex_keys_for_inplace`]'s own error, so it can
/// tell its refusal from a parse or nesting-depth error the walk also raises.
#[derive(Debug)]
struct ComplexKeyRefusal;

impl core::fmt::Display for ComplexKeyRefusal {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        f.write_str("complex mapping key")
    }
}

impl std::error::Error for ComplexKeyRefusal {}

/// [`validate_yaml_display_keys`]'s walk; `refuse_complex` additionally raises
/// [`ComplexKeyRefusal`] once the whole document has been walked and held a
/// complex key (#3463).
fn walk_yaml_display_keys(bytes: &[u8], refuse_complex: bool, after_bom: bool) -> Result<()> {
    fn walk<W: AsRef<[u64]> + Clone>(
        cursor: YamlCursor<'_, W>,
        depth: usize,
        saw_complex: &mut bool,
    ) -> Result<()> {
        // The same limit `yaml_to_owned_value` recurses under; a document
        // deeper than this is refused there rather than overflowing here.
        check_nesting_depth(depth).map_err(|e| anyhow::anyhow!("{e}"))?;
        match cursor.value() {
            YamlValue::Mapping(fields) => {
                let mut seen: IndexMap<String, ()> = IndexMap::new();
                let mut guard = DisplayKeyGuard::default();
                // STYLE-0013: `resolve_display_key` directly, not
                // `DocumentField::checked_key` -- this walks `YamlFields`
                // from a `YamlCursor` (no `DocumentField` to call it on),
                // and YAML has no `,`/`:` member delimiters for the
                // delimiter half to check; only the shared key rule applies.
                for field in fields {
                    // Noted, not raised, so the walk still reaches a second
                    // complex key: a colliding pair keeps the "ambiguous"
                    // diagnostic every other route gives it (#1749/#2519).
                    let key =
                        resolve_display_key::<YqSemantics, _, _>(&field.key(), &seen, &mut guard)
                            .map_err(|e| anyhow::anyhow!("{e}"))?
                            // Never `None` for YAML (#222), as in
                            // `yaml_to_owned_value`.
                            .unwrap_or_default();
                    *saw_complex |= field
                        .key()
                        .display_key_kind()
                        .is_some_and(|(_, is_fallback)| is_fallback);
                    seen.insert(key, ());
                    walk(field.value_cursor(), depth + 1, saw_complex)?;
                }
                Ok(())
            }
            YamlValue::Sequence(elements) => {
                let mut rest = elements;
                // `uncons_resolved_cursor`, matching `yaml_to_owned_value`'s
                // own sequence arm and its #835 note.
                while let Some((elem_cursor, next)) = rest.uncons_resolved_cursor() {
                    walk(elem_cursor, depth + 1, saw_complex)?;
                    rest = next;
                }
                Ok(())
            }
            _ => Ok(()),
        }
    }

    let index =
        build_yq_source(bytes, after_bom).map_err(|e| anyhow::anyhow!("YAML parse error: {e}"))?;
    let mut saw_complex = false;
    walk(index.root(bytes), 0, &mut saw_complex)?;
    if refuse_complex && saw_complex {
        return Err(ComplexKeyRefusal.into());
    }
    Ok(())
}

/// Convert a YAML cursor to an OwnedValue for jq evaluation.
///
/// One walk with the library's other materializers (#2664):
/// `eval_generic::to_owned_cursor_at_depth` does the explicit-tag lookup
/// (#224, through an alias #903, on a bare-`-` item #835), the quoted-string
/// short-circuit, the sequence/mapping recursion and the shared
/// `resolve_display_key` guard (#1749/#2519) that this function used to
/// restate by hand.
///
/// This used to materialize a tag-forced float through its own
/// `to_owned_value_for_json_bridge`, which re-spelled `!!float 2` as the
/// literal `2.0` so it would survive [`evaluate_input`]'s reindex round trip
/// as a float (#1176). Since #2902 that round trip writes a bare `Float` as a
/// token that reparses to the same `Float`, so the re-spelling carried nothing
/// and leaked its literal into string builtins instead: `--eval-all '.a |
/// tostring'` on `a: !!float 2` answered `"2.0"` where yq answers `"2"` (and
/// where the default route and every other materializer already did, #1090).
/// Folding onto the library's one walk (#2664) retired it.
pub(super) fn yaml_to_owned_value<W: AsRef<[u64]> + Clone>(
    cursor: YamlCursor<'_, W>,
) -> Result<OwnedValue> {
    to_owned_yaml_cursor::<YqSemantics, _>(&cursor).map_err(|e| anyhow::anyhow!("{e}"))
}
