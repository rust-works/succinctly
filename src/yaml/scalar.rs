//! Plain-scalar type resolution for the YAML 1.2 core schema.
//!
//! This module is the single source of truth for deciding whether a *plain*
//! (unquoted) YAML scalar is a null, bool, int, float, or string, per the
//! [YAML 1.2 core schema](https://yaml.org/spec/1.2.2/#103-core-schema).
//! It is used by tag inference, the YAML→JSON transcoders, the typed getters
//! (`as_i64`, `as_bool`, …), and the yq CLI's DOM conversion, so those paths
//! cannot drift apart (issue #226).
//!
//! Callers are responsible for gating: only plain scalars resolve. Quoted and
//! block scalars are always strings and must not be passed here.
//!
//! Deliberate deviations from `yq` (which resolves YAML 1.1 legacy forms via
//! go-yaml): underscored numbers (`1_000`), uppercase base prefixes (`0X2A`),
//! binary (`0b101`), and signed hex/octal (`-0x2A`) all stay strings here, as
//! the 1.2 core schema requires. Hex/octal that overflows `i64` also stays a
//! string (`yq` errors on its own JSON output for such values). See
//! `docs/compliance/yaml/1.2.md` for the full table.
//!
//! `succinctly yq` reads the first two as numbers, as yq does, through
//! [`resolve_plain_yq`] (#8594).
//!
//! # Examples
//!
//! ```
//! use succinctly::yaml::{resolve_plain, ResolvedScalar};
//!
//! assert_eq!(resolve_plain("Null"), ResolvedScalar::Null);
//! assert_eq!(resolve_plain("0x2A"), ResolvedScalar::Int(42));
//! assert_eq!(resolve_plain(".5"), ResolvedScalar::Float(0.5));
//! // Bare `nan`/`inf` require the leading dot in 1.2 core; these are strings.
//! assert_eq!(resolve_plain("nan"), ResolvedScalar::Str);
//! assert_eq!(resolve_plain("1_000"), ResolvedScalar::Str);
//! ```

#[cfg(not(test))]
use alloc::{borrow::Cow, format, string::String, string::ToString};
#[cfg(test)]
use std::borrow::Cow;

use super::light::format_float_with_fraction;
use crate::jq::OwnedValue;
// A YAML scalar is real yq's number, and yq's number model is Go's
// correctly-rounded `ParseFloat` -- the plain parse `YqSemantics` selects
// (#2936). Today this cannot be observed either way (a preservable YAML
// float literal is capped at 17 significant digits, where jq's rounding is
// the identity), but #3040 may lift that cap, and the mode must already be
// right when it does.
use crate::jq::YqSemantics;

/// The resolved type (and parsed value) of a plain YAML scalar.
///
/// Numeric variants carry the parsed value because some spellings (`0x2A`)
/// cannot be re-parsed by the consumer with `str::parse` — emitters must use
/// the carried value, never echo the source text.
///
/// Non-finite `Float`s arise only from the explicit `.inf`/`.nan` family;
/// numeric syntax that overflows to infinity (`1e999`) resolves to [`Str`],
/// matching both the 1.2 core schema boundary and go-yaml's behaviour.
///
/// [`Str`]: ResolvedScalar::Str
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ResolvedScalar {
    /// `null`, `Null`, `NULL`, `~`, or the empty string.
    Null,
    /// `true`/`True`/`TRUE` or `false`/`False`/`FALSE`.
    Bool(bool),
    /// Decimal (`42`, `+42`, `-7`), hex (`0x2A`), or octal (`0o52`) integer.
    Int(i64),
    /// Finite float (`3.14`, `.5`, `1e-2`) or the `.inf`/`.nan` family.
    Float(f64),
    /// Anything else — including YAML 1.1 legacy forms (`yes`, `1_000`,
    /// `0b101`) and bare `nan`/`inf`/`Infinity`.
    Str,
}

impl ResolvedScalar {
    /// Returns the YAML tag for this resolution (`"!!int"`, `"!!str"`, …).
    #[must_use]
    pub fn tag(self) -> &'static str {
        match self {
            Self::Null => "!!null",
            Self::Bool(_) => "!!bool",
            Self::Int(_) => "!!int",
            Self::Float(_) => "!!float",
            Self::Str => "!!str",
        }
    }

    /// Returns the jq-style type name for this resolution (`"number"`, …).
    #[must_use]
    pub fn type_name(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::Int(_) | Self::Float(_) => "number",
            Self::Str => "string",
        }
    }

    /// Converts this resolution to jq's [`OwnedValue`], given `text` — the
    /// scalar's original source text (used for the `Str` case, and, for a
    /// `Float` that also passes `is_preservable_float_literal`, to
    /// preserve a whole-number float's spelling through materialization —
    /// issue #918: `2.0`'s decimal point otherwise vanishes via bare
    /// `f64::Display`, since `Int`/`Float`/`Bool`/`Null` carry no source
    /// text of their own to fall back on).
    ///
    /// Three independent `ResolvedScalar -> OwnedValue` match arms (issue
    /// #907) collapse into this one: `crate::jq::eval_generic`'s
    /// tagged-scalar materialization, the yq CLI's DOM conversion
    /// (`yq_runner.rs`), and the `load()` builtin's YAML loader
    /// (`eval.rs`) all had their own copy before, which is exactly how the
    /// yq-CLI and `load()` copies missed #918's literal-preservation fix
    /// when it landed only in `eval_generic.rs`. Two further siblings that
    /// produce JSON *text* directly rather than an `OwnedValue`
    /// (`light.rs`'s `write_resolved_scalar_as_json`/
    /// `stream_resolved_scalar_as_json`) are a different output type and
    /// weren't folded in here — see the #907 follow-up issue.
    ///
    /// A tag-forced float (`!!float 2`) stays a bare
    /// [`OwnedValue::Float`] here, keeping the value's *text* out of it -- bar
    /// an integer past `i64`, whose digits are its value (`!!float
    /// 99999999999999999999 | tostring` answers them, #4921) -- so
    /// string-producing builtins answer what real yq answers
    /// (`!!float 2 | tostring` is `2`, #1090). A variant of this method that
    /// re-spelled it as `2.0` to survive the `yq` runner's reindex round trip
    /// (#1176) was removed by #2664: since #2902 a bare `Float` survives that
    /// round trip as itself, and the literal it baked in leaked into
    /// `tostring` on the `--eval-all`/`--slurp` routes.
    #[must_use]
    pub fn to_owned_value(self, text: Cow<'_, str>) -> OwnedValue {
        match self {
            Self::Null => OwnedValue::Null,
            Self::Bool(b) => OwnedValue::Bool(b),
            // #2802: a spelled integer (`0x1f`, `0o17`, `01`, `+5`) keeps its text, as a float's
            // `.5` or `2.0` does; the JSON writers ask for the number ([`spelled_int_json_text`]).
            Self::Int(n) if is_spelled_int(&text) => {
                OwnedValue::NumberLiteral(crate::jq::NumberRepr::Int(n), text.into_owned().into())
            }
            Self::Int(n) => OwnedValue::Int(n),
            Self::Float(_) if is_preservable_float_literal(&text) => {
                OwnedValue::from_number_literal::<YqSemantics>(&text)
            }
            // #6958: an underscored float (`!!float 1_0.5`) keeps its text, as an underscored
            // integer does. Built directly: `from_number_literal` reads `1_000` as an integer.
            Self::Float(f) if underscored_float_value(&text) == Some(f) => {
                OwnedValue::NumberLiteral(crate::jq::NumberRepr::Float(f), text.into_owned().into())
            }
            // #6866: `08` resolves to a float and keeps its text like `007.5` does.
            Self::Float(_) if is_zero_padded_with_8_or_9(&text) => {
                OwnedValue::from_number_literal::<YqSemantics>(&text)
            }
            // #1071: a document `.inf`/`.NaN` keeps its spelling, which is what
            // tells it from a computed non-finite (a bare `Float`).
            Self::Float(f) if !f.is_finite() && nonfinite_literal_index(&text).is_some() => {
                OwnedValue::from_number_literal::<YqSemantics>(&text)
            }
            // #1129/#4921: an integer past `i64` keeps the digits the document
            // spelled, whether it resolved from its plain spelling or was
            // forced by `!!float`; the JSON writers still ask for the rounded
            // double ([`overflowed_int_json_text`]).
            Self::Float(f) if f.is_finite() && is_overflowed_int_literal(&text) => {
                OwnedValue::from_number_literal::<YqSemantics>(&text)
            }
            Self::Float(f) => match preservable_float_literal_text(&text) {
                // #1356: the spelling (`+2.0`, `2.`, `007.5`, `1.e5`) rides as the literal's text,
                // as an integer's does; the JSON writers ask for the number
                // ([`spelled_float_json_text`]).
                Some(_) => OwnedValue::from_number_literal::<YqSemantics>(&text),
                // #2438: same document boundary as `to_owned_at_depth`'s own
                // bare-float arm (`src/jq/eval_generic.rs`) -- a tag-forced
                // float with no literal to keep (`!!float 0x1p70`-shaped
                // text, or one past the digit bound) reaches `OwnedValue`
                // here, and needs the identical provenance record.
                None => OwnedValue::from_document_float(f),
            },
            Self::Str => OwnedValue::String(text.into_owned().into()),
        }
    }
}

/// Resolves a plain (unquoted) YAML scalar under the 1.2 core schema.
///
/// This is the *JSON-sourced* reading: `-0` is the integer zero here, as in
/// yq's JSON decoder. A scalar read from a YAML document goes through
/// [`resolve_plain_sourced`] (usually via `YamlString::resolve_plain_scalar`),
/// which resolves exactly `-0` as a float, as go-yaml does (#3445). Call this
/// one directly only where the source is JSON or the question is about the
/// text alone.
///
/// Dispatches on the first byte so that non-matching scalars (the common
/// case in the transcode hot path) exit after at most a couple of byte
/// comparisons; full-string comparisons and numeric parses only run inside
/// the arm that the first byte selects.
#[must_use]
#[inline(always)]
pub fn resolve_plain(s: &str) -> ResolvedScalar {
    let bytes = s.as_bytes();
    let Some(&first) = bytes.first() else {
        return ResolvedScalar::Null;
    };
    match first {
        b'n' => keyword(s == "null", ResolvedScalar::Null),
        b'N' => keyword(s == "Null" || s == "NULL", ResolvedScalar::Null),
        b'~' => keyword(bytes.len() == 1, ResolvedScalar::Null),
        b't' => keyword(s == "true", ResolvedScalar::Bool(true)),
        b'T' => keyword(s == "True" || s == "TRUE", ResolvedScalar::Bool(true)),
        b'f' => keyword(s == "false", ResolvedScalar::Bool(false)),
        b'F' => keyword(s == "False" || s == "FALSE", ResolvedScalar::Bool(false)),
        b'.' => resolve_dot(s),
        b'+' | b'-' => resolve_signed(s, bytes),
        b'0'..=b'9' => resolve_number(s, bytes),
        _ => ResolvedScalar::Str,
    }
}

/// [`resolve_plain`] for a plain scalar whose source is known (#3445).
///
/// yq's YAML decoder (go-yaml) resolves exactly `-0` as a float that keeps its
/// sign, where its JSON decoder reads `-0` as the integer zero `resolve_plain`
/// returns. `json_sourced` is the index's own flag for JSON text, which this
/// crate parses with the YAML grammar. Every other scalar, and `-00`/`0`/`+0`
/// (integers in both), resolve exactly as `resolve_plain` does.
#[must_use]
#[inline(always)]
pub fn resolve_plain_sourced(s: &str, json_sourced: bool) -> ResolvedScalar {
    // Checked on the *result*: only a scalar that resolved to the integer zero
    // can be a `-0`, so every other plain scalar pays one discriminant
    // compare, not a string compare, on the streaming hot path.
    match resolve_plain(s) {
        ResolvedScalar::Int(0) if !json_sourced && s == "-0" => ResolvedScalar::Float(-0.0),
        // #6866: go-yaml reads a leading `0` as octal, which an `8` or `9` breaks, and falls back to
        // the float: `08` is `!!float` in a YAML document, `8.0` in JSON.
        ResolvedScalar::Int(n) if !json_sourced && is_zero_padded_with_8_or_9(s) => {
            // The float go-yaml's `ParseFloat` reads, which is the rounded text above 2^53.
            ResolvedScalar::Float(s.parse().unwrap_or(n as f64))
        }
        // #3577: yq's JSON decoder types a whole-valued float as an integer
        // (`2.0`, `1e2` and `-0.0` are `!!int`), where go-yaml keeps it a
        // float. A YAML document's `2.0` is untouched.
        ResolvedScalar::Float(f) if json_sourced => {
            whole_float_as_int(f).map_or(ResolvedScalar::Float(f), ResolvedScalar::Int)
        }
        resolved => resolved,
    }
}

/// [`resolve_plain_sourced`] for a plain scalar of a YAML document as `succinctly yq` reads it
/// (#8594): the core schema, plus the go-yaml number spellings yq can calculate with.
///
/// `1_000`, `0x1_0`, `0X2A` and `1_000.5` are numbers here and strings to [`resolve_plain`]. A
/// spelling yq tags as a number but then fails to read (`0b101`, `0O17`, `-0x2A`, `1__0.5`)
/// stays a string.
#[doc(hidden)]
#[must_use]
#[inline]
pub fn resolve_plain_yq(s: &str) -> ResolvedScalar {
    match resolve_plain_sourced(s, false) {
        ResolvedScalar::Str => yq_legacy_number(s).unwrap_or(ResolvedScalar::Str),
        resolved => resolved,
    }
}

/// The number yq reads `s` as, for a text the core schema calls a string.
///
/// Only an `_` or a `0X` prefix can make one, so every other string leaves after a byte scan.
/// The type is go-yaml's ([`go_yaml_resolved_tag`]) and the value is what yq's own `parseInt64`
/// ([`spelled_int_value`]) or `ParseFloat` ([`underscored_float_value`]) then reads.
fn yq_legacy_number(s: &str) -> Option<ResolvedScalar> {
    let bytes = s.as_bytes();
    if !matches!(bytes.first(), Some(b'0'..=b'9' | b'+' | b'-' | b'.'))
        || !(bytes.starts_with(b"0X") || bytes.contains(&b'_'))
    {
        return None;
    }
    match super::encode_style::go_yaml_resolved_tag(s) {
        "!!int" => spelled_int_value(s).map(ResolvedScalar::Int),
        "!!float" => underscored_float_value(s).map(ResolvedScalar::Float),
        _ => None,
    }
}

/// Whether `s` is decimal digits (after an optional sign) that start with `0` and hold an `8` or a
/// `9` (`08`, `0018`, `-09`): the spellings go-yaml reads as a float, because it tries a leading
/// `0` as octal first (#6866). A scalar that does not start with `0` pays two byte compares.
#[inline(always)]
pub(crate) fn is_zero_padded_with_8_or_9(s: &str) -> bool {
    let bytes = s.as_bytes();
    let digits = match bytes.first() {
        Some(b'+' | b'-') => &bytes[1..],
        _ => bytes,
    };
    digits.len() > 1
        && digits[0] == b'0'
        && digits.iter().all(u8::is_ascii_digit)
        && digits.iter().any(|&d| d >= b'8')
}

/// The integer yq's JSON decoder reads a whole-valued float as, or `None` for a
/// float it keeps (#2902, #3577).
///
/// Go's `f == float64(int64(f))` with a saturating cast, which Rust's `as` also
/// is: `1.0`, `1e2`, `-0.0` and `20000000000.0` are integers, as is
/// `9223372036854775808.0` (it saturates to `9223372036854775807`, whose
/// `float64` is itself), while `1e19`, `1e300`, `2.5` and every non-finite
/// value stay floats. Captured live from yq v4.53.3 with `-p json`.
///
/// The single definition both routes share: the DOM route
/// (`OwnedValue::from_number_literal_plain`) and the cursor route
/// ([`resolve_plain_sourced`]) typed these differently until #3577.
#[must_use]
#[inline(always)]
pub fn whole_float_as_int(f: f64) -> Option<i64> {
    (f.is_finite() && (f as i64) as f64 == f).then_some(f as i64)
}

#[inline(always)]
fn keyword(matched: bool, resolved: ResolvedScalar) -> ResolvedScalar {
    if matched {
        resolved
    } else {
        ResolvedScalar::Str
    }
}

/// Resolves scalars starting with `.`: the `.inf`/`.nan` family, else a
/// leading-dot float such as `.5`.
#[inline(always)]
fn resolve_dot(s: &str) -> ResolvedScalar {
    match s {
        ".inf" | ".Inf" | ".INF" => ResolvedScalar::Float(f64::INFINITY),
        ".nan" | ".NaN" | ".NAN" => ResolvedScalar::Float(f64::NAN),
        _ => parse_float(s),
    }
}

/// Resolves scalars starting with `+` or `-`: signed infinities, else a
/// signed number. Signed hex/octal (`-0x2A`) is not core schema and falls
/// through the decimal parses to `Str`.
#[inline(always)]
fn resolve_signed(s: &str, bytes: &[u8]) -> ResolvedScalar {
    match bytes.get(1) {
        Some(b'.') => match s {
            "+.inf" | "+.Inf" | "+.INF" => ResolvedScalar::Float(f64::INFINITY),
            "-.inf" | "-.Inf" | "-.INF" => ResolvedScalar::Float(f64::NEG_INFINITY),
            // `-.5` / `+.5` are floats; `.nan` takes no sign, so `-.nan`
            // fails the parse and resolves to `Str`.
            _ => parse_float(s),
        },
        Some(b'0'..=b'9') => parse_int_or_float(s),
        // `+inf`, `-_1`, a bare sign, … — never numeric in the core schema.
        _ => ResolvedScalar::Str,
    }
}

/// The twelve plain spellings `resolve_dot`/`resolve_signed` read as a
/// non-finite float, in the order `nonfinite_literal_index` numbers them
/// (#1071).
///
/// A document scalar spelled one of these keeps its bytes the way every other
/// float literal does: yq echoes `.NaN`, `-.INF` and `+.inf` as written, where
/// a *computed* non-finite is Go's `NaN`/`+Inf`/`-Inf`. The reindex bridge
/// numbers them to smuggle the exact spelling through its JSON text.
pub const NONFINITE_LITERALS: [&str; 12] = [
    ".inf", ".Inf", ".INF", "+.inf", "+.Inf", "+.INF", "-.inf", "-.Inf", "-.INF", ".nan", ".NaN",
    ".NAN",
];

/// The position of `s` in [`NONFINITE_LITERALS`], or `None` for any other text.
#[must_use]
pub(crate) fn nonfinite_literal_index(s: &str) -> Option<usize> {
    NONFINITE_LITERALS.iter().position(|&literal| literal == s)
}

/// The double a [`NONFINITE_LITERALS`] spelling stands for, or `None` for any
/// other text: the same answer [`resolve_plain`] gives it.
#[must_use]
pub(crate) fn nonfinite_literal_value(s: &str) -> Option<f64> {
    match nonfinite_literal_index(s)? {
        0..=5 => Some(f64::INFINITY),
        6..=8 => Some(f64::NEG_INFINITY),
        _ => Some(f64::NAN),
    }
}

/// Resolves scalars starting with a digit: `0x`/`0o` based integers, else a
/// decimal int or float.
#[inline(always)]
fn resolve_number(s: &str, bytes: &[u8]) -> ResolvedScalar {
    if bytes[0] == b'0' && bytes.len() > 2 {
        match bytes[1] {
            b'x' => return parse_radix(&s[2..], 16),
            b'o' => return parse_radix(&s[2..], 8),
            _ => {}
        }
    }
    parse_int_or_float(s)
}

/// Parses the digit part of a `0x`/`0o` scalar.
///
/// The core schema allows no sign inside based integers, but
/// `i64::from_str_radix` accepts a leading `+`/`-`, so reject those before
/// delegating. Invalid digits and `i64` overflow both resolve to `Str`.
#[inline(always)]
fn parse_radix(digits: &str, radix: u32) -> ResolvedScalar {
    if matches!(digits.as_bytes().first(), None | Some(b'+' | b'-')) {
        return ResolvedScalar::Str;
    }
    match i64::from_str_radix(digits, radix) {
        Ok(n) => ResolvedScalar::Int(n),
        Err(_) => ResolvedScalar::Str,
    }
}

#[inline(always)]
fn parse_int_or_float(s: &str) -> ResolvedScalar {
    if let Ok(n) = s.parse::<i64>() {
        return ResolvedScalar::Int(n);
    }
    parse_float(s)
}

/// Parses a general float, requiring a finite result.
///
/// The finite guard is what keeps Rust's over-accepting `f64` parser inside
/// the core schema: overflow like `1e999` is rejected (go-yaml likewise
/// rejects it), while underflow like `1e-999` resolves to `Float(0.0)` —
/// exactly go-yaml's accept/reject boundary. The spellings `inf`/`nan`/
/// `Infinity` never reach this function (first-byte dispatch), and signed
/// forms like `+inf` that do reach it parse non-finite and are rejected here.
///
/// `pub(crate)`, not `fn`: [`crate::yaml::parser::json_strict_plain_scalar_ok`]
/// (#2778) reuses the finite-`f64`-parse primitive for the *unrelated*
/// question of JSON's `strconv.ParseFloat`-derived scalar boundary, which
/// happens to want the identical `s.parse::<f64>()` + `is_finite()` check —
/// share the primitive, not the surrounding core-schema dispatch above,
/// which that caller must not pull in (it accepts `~`/`.inf`/`0x2A`/`+1`,
/// all of which real yq's JSON front end rejects).
#[inline(always)]
pub(crate) fn parse_float(s: &str) -> ResolvedScalar {
    match s.parse::<f64>() {
        Ok(f) if f.is_finite() => ResolvedScalar::Float(f),
        _ => ResolvedScalar::Str,
    }
}

/// True if `s` is valid JSON number syntax (RFC 8259) end to end: optional
/// leading `-`, then `0` or a non-zero-led digit run, optional `.`-fraction
/// (at least one digit), optional exponent (at least one digit).
///
/// This module's own numeric [`ResolvedScalar`] variants "carry the parsed
/// value... emitters must use the carried value, never echo the source
/// text" (see the type's doc comment) precisely because YAML's core-schema
/// number grammar is looser than JSON's: a leading-dot float (`.5`), a
/// leading `+` (`+.5`), a leading zero followed by more digits (`007.5`),
/// or a bare trailing dot (`1.`) all resolve here but are not valid JSON
/// number text, and hex/octal ints (`0x2A`) obviously aren't either. A
/// caller that ignores that warning and hands such text to something
/// expecting JSON syntax — as `OwnedValue::NumberLiteral`'s downstream
/// reindexing bridge does — gets a value silently misclassified as a parse
/// error instead of a number (confirmed via the `tag` builtin, which maps
/// that error node to `!!null` for a scalar that plainly has a `!!float`
/// tag) rather than erroring loudly. This predicate is how
/// [`super::light`]'s `number_literal()` override decides which literals
/// are safe to echo *verbatim*; [`preservable_float_literal_text`] widens
/// beyond it by normalizing first, for text this rejects outright.
///
/// This grammar is the same one `crate::json::validate::is_valid_number`
/// implements (extracted from this exact function, #957/#966) — delegate
/// rather than hand-roll a second copy.
#[must_use]
fn is_json_number_syntax(s: &str) -> bool {
    crate::json::validate::is_valid_number(s.as_bytes())
}

/// True if `s` is safe *and worthwhile* to preserve verbatim as a
/// document-sourced float's `NumberLiteral` text — used by both YAML's
/// [`super::light`] `number_literal()` override (a plain scalar) and its
/// `!!float`-tag resolution path (an explicitly-tagged one), so the two
/// don't drift into re-answering this question differently.
///
/// Requires, beyond [`is_json_number_syntax`]:
/// - **A literal `.` or an exponent (`e`/`E`).** A bare digit run only
///   resolves to [`Float`](ResolvedScalar::Float) when it overflows `i64`
///   (`parse_int_or_float`'s fallback) — that's not a value someone spelled
///   as a float, it's an integer too big for `i64`. Its digits are kept by
///   [`is_overflowed_int_literal`] instead (#1129), since the JSON writers
///   must still print it as the float yq encodes. Either a decimal
///   point or an exponent is unambiguous float syntax on its own (`1e2`
///   has no `.` but is still a float, not an overflowed integer), so
///   either is sufficient here.
/// - **No cap on the digit count** (#3040). A YAML scalar's value is its text, and real
///   yq keeps that text byte-for-byte until an operation computes a new number -- including
///   a literal with more significant digits than an `f64` holds (`2.7293109604053567083`).
///   An earlier version capped the mantissa at 17 significant digits (#1008, #1211) so the
///   text would not "overstate precision the parse step discarded"; that rewrote an
///   untouched value on every route but top-level streaming. Arithmetic still uses the
///   plain, correctly-rounded `f64` parse, as Go's `ParseFloat` does.
///
/// Exponent notation used to be excluded here entirely (issue #1008's
/// original symptom): the reasoning was that `format_number_jq_compat` —
/// one formatter this text can flow through — re-normalizes exponents
/// (uppercase `E`, forced sign) regardless, so "there was nothing gained"
/// by preserving the source spelling. That premise doesn't hold for every
/// caller: several yq output paths (`emit_yaml_value_at_depth`,
/// `format_json_impl` in yq mode, `stream_owned_value_json`'s finite-literal
/// hook) echo a `NumberLiteral`'s text directly rather than routing it
/// through jq's reformatter, and real yq preserves scientific-notation
/// literals byte-for-byte regardless of magnitude — confirmed empirically
/// against the pinned oracle (`1e100` stays `1e100`, `1E5` stays `1E5`).
///
/// A YAML-legal-but-JSON-unsafe spelling (`+2.0`, `1.`, `007e2`) still
/// fails this directly, even after #954 -- see
/// [`preservable_float_literal_text`], which normalizes to an equivalent
/// JSON-safe spelling before falling back to this same check.
#[must_use]
pub(super) fn is_preservable_float_literal(s: &str) -> bool {
    (s.contains('.') || s.contains(['e', 'E'])) && is_json_number_syntax(s)
}

/// Longest decimal-digit run [`is_overflowed_int_literal`] accepts (#1129): the 309
/// integer digits of `f64::MAX`. A longer run is infinite as a double, so it never
/// resolves to a [`Float`](ResolvedScalar::Float) in the first place; the bound
/// keeps the predicate's own scan short on a JSON writer's hot path.
pub(crate) const MAX_OVERFLOWED_INT_LITERAL_LEN: usize = 309;

/// True if `s` is a decimal integer spelling too big for `i64`
/// (`99999999999999999999`, `-9223372036854775809`, `+99999999999999999999`,
/// `0099999999999999999999`): the digits `resolve_plain` turns into a
/// [`Float`](ResolvedScalar::Float) only because `parse_int_or_float`'s `i64`
/// parse failed (#1129), or that a `!!float` tag forces to one.
///
/// Real yq keeps such a scalar's text byte-for-byte (`tostring`, `"\(.)"`,
/// `.a = .a` all answer `99999999999999999999`) while its JSON encoder prints
/// the rounded float (`100000000000000000000.0`), so the text has to ride along
/// with the value and each JSON writer has to ask for the rounded spelling
/// ([`overflowed_int_json_text`]). The optional sign may be `-` or `+` and the
/// run may carry leading zeros (#4921): the text is the value there too, and
/// the JSON writers never print it -- they print the double -- so being no
/// valid JSON number text costs nothing there. The reindex bridge is the one
/// reader that takes the text as number syntax; it reads the leading zeros
/// the way it reads `007` and keeps a `+` for this shape
/// ([`JsonNumber::bridge_signed_overflowed_int`](crate::json::light::JsonNumber)).
///
/// Does not check finiteness: a 400-digit run is also `[-]digits`, and the
/// caller already holds the parsed `f64` to decide that. The 309-digit bound
/// counts leading zeros too, so a longer padded run keeps the older rounded
/// path: this runs on every literal a JSON writer prints, and the scan stays
/// short.
#[must_use]
pub(crate) fn is_overflowed_int_literal(s: &str) -> bool {
    // `i64::MAX` is 19 digits, so nothing shorter overflows: the common numeric
    // literal leaves here without a scan.
    if s.len() < 19 {
        return false;
    }
    let digits = s.strip_prefix(['-', '+']).unwrap_or(s);
    (19..=MAX_OVERFLOWED_INT_LITERAL_LEN).contains(&digits.len())
        && digits.bytes().all(|b| b.is_ascii_digit())
        && s.parse::<i64>().is_err()
}

/// yq's JSON spelling of the integer-shaped literal `raw`, or `None` when
/// `raw` is not a bare decimal integer past `i64` (or not a finite double).
///
/// The literal's text is what `tostring` echoes, but yq's JSON encoder prints the double it parsed, `100000000000000000000.0`
/// where the text says `99999999999999999999` (#1129). The spelling is exactly
/// what the bare `Float` this literal replaced printed, so the JSON output is
/// byte-identical to before the text was kept.
#[must_use]
pub fn overflowed_int_json_text(raw: &str) -> Option<String> {
    if !is_overflowed_int_literal(raw) {
        return None;
    }
    let f: f64 = raw.parse().ok().filter(|f: &f64| f.is_finite())?;
    // Past `i64` is always past yq's scientific threshold, which is where its
    // JSON writer keeps the decimal point: `100000000000000000000.0`.
    Some(format_float_with_fraction(f))
}

/// What yq's JSON encoder writes for a spelled integer (#2802).
///
/// `None` when the text is already what it writes. `0x1f`, `0o17`, `01`, `007` and `+5` are
/// the integers `31`, `15`, `1`, `7` and `5` there, but `tostring`, YAML output
/// and the reindex bridge keep the text.
///
/// Mirrors [`overflowed_int_json_text`]: the text is the value's spelling, the
/// JSON writers ask for the number.
#[must_use]
pub fn spelled_int_json_text(raw: &str) -> Option<String> {
    spelled_int_value(raw).map(|n| alloc::format!("{n}"))
}

/// Whether `raw` is an integer spelled other than the way it prints ([`spelled_int_json_text`]).
///
/// Allocation-free, for the callers that only ask.
#[must_use]
pub fn is_spelled_int(raw: &str) -> bool {
    spelled_int_value(raw).is_some()
}

/// The integer a spelled-integer text names, `None` for any other text (and for a canonical one).
///
/// yq's `parseInt64` grammar (`pkg/yqlib/lib.go`): every `_` is dropped, then a `0x`/`0X` (hex)
/// or `0o` (octal) prefix is read off the whole string -- so a sign *after* it is part of the
/// digits (`0x-10`, which yq's arithmetic writes) and one *before* it defeats it (`-0x10` is
/// no integer) -- else a plain decimal, which keeps its zeros and `+` as spelling (`007`, `+5`).
///
/// A float literal, an exponent form and the canonical integer (`42`, `-7`, `0`) return after
/// a byte scan, without parsing.
pub(crate) fn spelled_int_value(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    let unsigned = bytes.strip_prefix(b"-").unwrap_or(bytes);
    // `-0` is a float of a YAML document, and a canonical decimal is just its value.
    if unsigned.is_empty()
        || raw == "-0"
        || (unsigned.iter().all(u8::is_ascii_digit) && (unsigned == b"0" || unsigned[0] != b'0'))
    {
        return None;
    }
    let stripped;
    let digits = if bytes.contains(&b'_') {
        stripped = raw.replace('_', "");
        stripped.as_str()
    } else {
        raw
    };
    if let Some(rest) = digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        i64::from_str_radix(rest, 16).ok()
    } else if let Some(rest) = digits.strip_prefix("0o") {
        i64::from_str_radix(rest, 8).ok()
    } else {
        digits.parse::<i64>().ok()
    }
}

/// Whether `raw` has the shape `0x-10` / `0o-17` that yq's arithmetic writes for a negative hex
/// or octal result (#3027): the only integer text of a value that reads back as a string.
#[must_use]
pub fn is_signed_prefixed_int_text(raw: &str) -> bool {
    matches!(raw.as_bytes(), [b'0', b'x' | b'o', b'-', ..])
}

/// Whether an integer literal's text reads back as a string when written nested (#3027, #1356).
///
/// yq then tags it `!!int`. go-yaml resolves a plain scalar as an integer when
/// `strconv.ParseInt(text without its underscores, 0, 64)` accepts it, so the text that does not
/// is the `0x-10` its arithmetic writes for a negative hex or octal result and a decimal with
/// zeros that is no octal number (`09`, `0_9`). So is `tonumber`'s unsigned underscore-led text
/// (`_1`), which yq tags although the same text with its underscores removed would read.
#[must_use]
pub fn int_text_reads_back_as_string(raw: &str) -> bool {
    raw.starts_with('_') || !go_parse_int_base0_accepts(raw)
}

/// Whether Go's `strconv.ParseInt(s, 0, 64)` syntax accepts `raw` with its underscores removed.
fn go_parse_int_base0_accepts(raw: &str) -> bool {
    let stripped: alloc::vec::Vec<u8> = raw.bytes().filter(|&b| b != b'_').collect();
    let unsigned = match stripped.as_slice() {
        [b'+' | b'-', rest @ ..] => rest,
        all => all,
    };
    let (radix, body): (u32, &[u8]) = match unsigned {
        [b'0', b'x' | b'X', body @ ..] => (16, body),
        [b'0', b'o' | b'O', body @ ..] => (8, body),
        [b'0', body @ ..] if !body.is_empty() => (8, body),
        body => (10, body),
    };
    !body.is_empty() && body.iter().all(|&b| char::from(b).is_digit(radix))
}

/// What yq's JSON encoder writes for a float spelled other than as JSON number syntax (#1356).
///
/// `+2.0`, `2.`, `007.5`, `1.e5` and `+1e5` are the floats `2.0`, `2.0`, `7.5`, `100000.0` and
/// `100000.0` there, but `tostring` and YAML output keep the text. `None` for text that is
/// already JSON number syntax or no float.
#[must_use]
pub fn spelled_float_json_text(raw: &str) -> Option<String> {
    if !is_spelled_float(raw) {
        return None;
    }
    if raw.contains('_') {
        return underscored_float_value(raw).map(format_float_with_fraction);
    }
    let f: f64 = raw.parse().ok().filter(|f: &f64| f.is_finite())?;
    Some(format_float_with_fraction(f))
}

/// The finite float an underscored float text names (`1_0.5`, `1_000`, `1_0e1_0`), or `None` for
/// any other text (#6958).
///
/// Go's `ParseFloat` takes an `_` only between two digits, and yq's tag-forced `!!float` reads the
/// text with them dropped ([`resolve_tagged`]); a misplaced one (`1__0.5`, `_1.5`, `1.5_`) is no
/// float. The text is the literal yq echoes through `tostring` and YAML output, as it does an
/// underscored integer's.
#[must_use]
pub(crate) fn underscored_float_value(raw: &str) -> Option<f64> {
    if !raw.contains('_') || !underscores_sit_between_digits(raw) {
        return None;
    }
    let digits = raw.replace('_', "");
    match resolve_plain(&digits) {
        ResolvedScalar::Float(f) if f.is_finite() => Some(f),
        // `-0_0` is the float -0 (`-00` reads as the integer 0, which has no sign to keep).
        ResolvedScalar::Int(0) if digits.starts_with('-') => Some(-0.0),
        ResolvedScalar::Int(n) => Some(n as f64),
        _ => None,
    }
}

/// Whether `raw` is an underscored float text (`underscored_float_value`): the one test the
/// writers ask before they keep it as text or tag it (#6958).
#[must_use]
pub fn is_underscored_float(raw: &str) -> bool {
    underscored_float_value(raw).is_some()
}

/// Whether `raw` is a float spelled other than as JSON number syntax ([`spelled_float_json_text`]).
#[must_use]
pub fn is_spelled_float(raw: &str) -> bool {
    // #6958: an underscored float is its text and nothing else.
    if raw.contains('_') {
        return underscored_float_value(raw).is_some();
    }
    // #6866: `08` is a float with no `.` or exponent to make it one, so it has no JSON-safe spelling
    // to normalize to and is a spelled float on its text alone.
    if is_zero_padded_with_8_or_9(raw) {
        return raw.parse::<f64>().is_ok_and(f64::is_finite);
    }
    has_non_json_float_marker(raw)
        && raw.parse::<f64>().is_ok_and(f64::is_finite)
        && preservable_float_literal_text(raw).is_some()
}

/// Whether `raw` carries a mark that keeps it from being JSON number syntax: a leading `+` or
/// dot, a trailing dot, a dot before the exponent, or a zero with a digit after it.
///
/// A necessary condition only, a few byte tests that let the ordinary `3.14` and `-1.5e3`
/// skip the full syntax scan on every JSON write.
fn has_non_json_float_marker(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    let unsigned = bytes.strip_prefix(b"-").unwrap_or(bytes);
    matches!(bytes.first(), Some(b'+'))
        || matches!(unsigned.first(), Some(b'.'))
        || matches!(bytes.last(), Some(b'.'))
        || matches!(unsigned, [b'0', b'0'..=b'9', ..])
        || raw.contains(".e")
        || raw.contains(".E")
}

/// The number yq's JSON encoder writes for a literal whose text is not what it writes.
///
/// An integer past `i64` ([`overflowed_int_json_text`]), a spelled one
/// ([`spelled_int_json_text`]), a spelled float ([`spelled_float_json_text`]) or `-0`. `None`
/// for every literal that is echoed.
///
/// `-0` is the integer zero of an expression literal (`-0`, `.a |= -0`, a JSON-sourced `-0`):
/// yq keeps its text for `tostring` and YAML output, and its JSON encoder prints `0` (#6051). A
/// YAML document's `-0` is a float, which never reaches this function as that text.
///
/// The text alone is ambiguous for a zero-padded `8`/`9` (`08`): this reads it as the integer
/// (`8`). A caller that holds the literal's number asks [`yq_json_number_text_for`] (#6899).
#[must_use]
pub fn yq_json_number_text(raw: &str) -> Option<String> {
    // The text alone reads a zero-padded `08` as the integer 8; ask `yq_json_number_text_for`
    // with the literal's number wherever it is known (#6899).
    yq_json_number_text_for(raw, false)
}

/// [`yq_json_number_text`] for a literal whose number is known to be a float (`is_float`) or an
/// integer (#6899).
///
/// The text alone cannot say. `08` is the float yq's JSON encoder writes as `8.0` when a YAML
/// document wrote it (go-yaml tries a leading `0` as octal, an `8` or `9` breaks it, #6866), and
/// the integer `8` when an explicit `!!int` tag forced it. Both are owned values holding the
/// text `08`, as a `NumberLiteral` of a float and of an integer, and the decimal parse of
/// [`spelled_int_json_text`] reads both as 8.
#[must_use]
pub fn yq_json_number_text_for(raw: &str, is_float: bool) -> Option<String> {
    if is_float && (is_zero_padded_with_8_or_9(raw) || raw.contains('_')) {
        return spelled_float_json_text(raw);
    }
    overflowed_int_json_text(raw)
        .or_else(|| spelled_int_json_text(raw))
        .or_else(|| spelled_float_json_text(raw))
        .or_else(|| (raw == "-0").then(|| "0".into()))
}

/// A normalized, JSON-safe equivalent spelling for `s`, for a `Float`
/// scalar whose text is YAML-legal but rejected outright by
/// [`is_preservable_float_literal`] (#954, the residual scope #918
/// deliberately left open) -- a companion fallback to that predicate, not
/// a replacement for it: callers check `is_preservable_float_literal(s)`
/// first and only reach for this on that check's `false` (this function
/// itself returns `None`, not `Some(s)`, when `s` was already
/// preservable, so it can't be mistaken for the primary check). Handles a
/// leading `+` stripped (`+1.0` -> `1.0`), a trailing bare `.` completed
/// with a `0` (`1.` -> `1.0`), and/or a redundant leading zero stripped
/// (`007e2` -> `7e2`, reusing
/// [`crate::json::validate::strip_redundant_leading_zeros`], #1149's own
/// JSON-side helper for the identical problem).
///
/// The normalized text is a JSON number, which the reindex bridge and the JSON writers could echo
/// as is. Since #1356 nothing stores it: a document float and `tonumber` keep the spelling as the
/// literal's text (as yq echoes `+1.0`, `1.` and `007e2` through `tostring`, `join` and YAML
/// output), and this function is the test of which spellings those are
/// ([`is_spelled_float`]), with the JSON writers printing yq's `FormatFloat` of the value
/// ([`spelled_float_json_text`]). Before then the normalization was the stored text, because an
/// emitted spelling that is not JSON (`1.`, `007e2`) corrupted the bridge's round trip -- which the
/// spelling token now carries instead.
///
/// `None` when nothing here helps (not `.`-or-exponent-shaped at all, or the
/// normalized text is still invalid, e.g.
/// `+1.2.3`) -- callers fall back to their own pre-existing bare-`Float`
/// handling unchanged.
///
/// Splits on the exponent marker first, mirroring
/// [`is_preservable_float_literal`]'s own mantissa/exponent split just
/// above, so the trailing-dot completion applies to the *mantissa*, not
/// the whole string -- an earlier draft completed a trailing `.` only at
/// the very end of `s`, missing a bare dot immediately before an exponent
/// (`1.e5`; code review caught this live, since it silently reproduced
/// #954's own self-inconsistency symptom for that one shape: falling
/// through to the bare-`Float` path left `tostring`/`join` disagreeing
/// with each other again, exactly what this function exists to prevent).
#[must_use]
pub(super) fn preservable_float_literal_text(s: &str) -> Option<String> {
    if is_preservable_float_literal(s) {
        return None;
    }
    let stripped_plus = s.strip_prefix('+').unwrap_or(s);
    // A leading dot (`.5`, `-.5`, `+.5e3`) gets the `0` JSON number syntax needs (#1356).
    let with_zero: Cow<'_, str> = match stripped_plus.strip_prefix("-.") {
        Some(rest) => Cow::Owned(format!("-0.{rest}")),
        None => match stripped_plus.strip_prefix('.') {
            Some(rest) => Cow::Owned(format!("0.{rest}")),
            None => Cow::Borrowed(stripped_plus),
        },
    };
    let stripped_plus: &str = &with_zero;
    let (mantissa, exponent) = match stripped_plus.find(['e', 'E']) {
        Some(exp_pos) => stripped_plus.split_at(exp_pos),
        None => (stripped_plus, ""),
    };
    let mantissa = match mantissa.strip_suffix('.') {
        Some(_) => format!("{mantissa}0"),
        None => mantissa.to_string(),
    };
    let mantissa = crate::json::validate::strip_redundant_leading_zeros(mantissa.as_bytes())
        .and_then(|stripped| String::from_utf8(stripped).ok())
        .unwrap_or(mantissa);
    let normalized = format!("{mantissa}{exponent}");
    is_preservable_float_literal(&normalized).then_some(normalized)
}

/// Whether emitting `text` as a plain YAML scalar would lose its float-ness.
///
/// A `!!float` tag is then needed to keep the value's type stable
/// across a round trip: `format_float_yq_yaml_nested` (`light.rs`) asks it to
/// decide whether nested YAML output must precede a computed float with
/// `!!float ` (#1090).
///
/// Deliberately defined as "what this crate's own YAML reader
/// ([`resolve_plain_yq`]) would say", rather than a hand-rolled scan for
/// `.`/`e`: a second, independent spelling of YAML's float grammar would drift
/// from the first (CLAUDE.md's #106 lesson: duplicated predicates diverge
/// silently), and the emitter and the reader must agree on whatever spelling
/// this crate writes. A YAML document's `-0` reads back as a float, so a
/// computed negative zero is emitted bare, as real yq does, rather than as
/// `!!float -0` (#3445).
#[doc(hidden)]
#[must_use]
pub fn needs_explicit_float_tag_in_yaml(text: &str) -> bool {
    !matches!(resolve_plain_yq(text), ResolvedScalar::Float(_))
}

/// Whether `tag` is the non-specific tag, `!` or its verbatim spelling `!<!>` (#6942).
///
/// It names no kind, so yq reads the node it marks as it would untagged: an empty plain scalar is
/// a null (`a: !` is `{"a":null}`), a value keeps its natural type (`a: ! 12` is the number `12`),
/// and `tag` answers the natural tag (`!!int`), not `!`. One definition for every site that asks.
#[must_use]
pub fn is_non_specific_tag(tag: &str) -> bool {
    matches!(tag, "!" | "!<!>")
}

/// Whether yq's `-e` reads a printed node with this text and explicit tag as no match (#8181).
///
/// yq v4.53.3 counts every printed node but a `!!null` one and a `!!bool` one whose text is
/// `false`. `None` when `tag` is no core `null` or `bool` tag, in the `!!` or the verbatim
/// `!<tag:yaml.org,2002:...>` spelling: a custom tag (`!foo false`) is a match whatever its text.
#[must_use]
pub fn yq_tagged_no_match(text: &str, tag: &str) -> Option<bool> {
    let name = tag
        .strip_prefix("!<tag:yaml.org,2002:")
        .and_then(|rest| rest.strip_suffix('>'))
        .or_else(|| tag.strip_prefix("!!"))?;
    match name {
        "null" => Some(true),
        "bool" => Some(text == "false"),
        _ => None,
    }
}

/// Force-resolves a scalar's value under an explicit YAML tag.
///
/// Handles the 5 core-schema tags (`!!str`, `!!null`, `!!bool`, `!!int`,
/// `!!float`), matching real `yq`'s behavior of applying tag coercion
/// *regardless of quoting style* — even a quoted `!!int "5"` becomes the
/// number `5`, not the string `"5"`. Returns `None` for a primary-handle custom
/// tag (`!foo`), a named-handle or non-core verbatim one, or no tag at all,
/// meaning "no override — resolve naturally instead" (`resolve_plain` for a
/// plain scalar, `Str` for quoted/block). Two cases answer
/// [`Str`](ResolvedScalar::Str) for every other tag: the empty text (#6291),
/// because a tag with no value is the empty string whatever the tag, and not
/// the null `resolve_plain("")` would be (but the non-specific tag, [`is_non_specific_tag`], decides
/// no kind and is `None` there, #6942); and a tag of the secondary handle
/// (`!!binary`, `!!set`, `!!foo`, `!!str:`) on any scalar (#6299), which is its
/// text in yq whatever the text would resolve to untagged. (The function sees
/// the text and the tag, not the quoting, so it says `Str` for a quoted scalar
/// too, which it is anyway.) The verbatim spelling of a core tag is that tag, and any
/// `%TAG` redefinition of `!`, `!!`, or `!name!` has already been resolved by the parser
/// before the tag reaches this function (#7234, #7363).
///
/// Divergence from `yq`: content that cannot be coerced to the forced numeric
/// type (`!!int "abc"`, `!!int -0x2A`) resolves to [`Str`](ResolvedScalar::Str)
/// here rather than reproducing `yq`'s behavior for that input, which is to
/// accept it at parse time and then crash formatting JSON output
/// (`strconv.ParseInt: parsing "abc": invalid syntax`). This loader is
/// non-validating by design and absorbs what it cannot make sense of rather
/// than erroring — see `docs/compliance/yaml/limitations.md`.
///
/// `!!int`/`!!float` reuse [`resolve_plain`]'s core-schema numeric grammar
/// (so `!!int 0x2A` is `42`, matching `yq`) rather than a bare
/// `str::parse`, and `!!float` additionally accepts int-shaped text
/// (`!!float 5` is `5.0`, matching `yq`) by widening a resolved `Int` —
/// including a hex/octal one (`!!float 0x2A` is `42.0`), where real `yq`
/// instead crashes: its float parser, unlike its int parser, does not
/// understand the `0x`/`0o` prefix.
///
/// `!!bool` matches the classic YAML 1.1 word list
/// (`y`/`yes`/`true`/`on`, and their `n`/`no`/`false`/`off` negatives)
/// case-insensitively, which is *broader* than `resolve_plain`'s core
/// schema `true`/`True`/`TRUE`/`false`/`False`/`FALSE` — an explicit `!!bool`
/// tag opts back into the legacy spellings the core schema otherwise
/// excludes to avoid the Norway problem. Anything else (`t`, `1`, `xyz`, …)
/// resolves to `false`, matching `yq`'s zero-value fallback.
#[must_use]
pub fn resolve_tagged(text: &str, tag: &str) -> Option<ResolvedScalar> {
    // #6299: the verbatim spelling of a core-schema tag is that tag (`!<tag:yaml.org,2002:int>` is
    // `!!int`), as yq reads it.
    if let Some(name) = tag
        .strip_prefix("!<tag:yaml.org,2002:")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        return resolve_tagged(text, &alloc::format!("!!{name}"));
    }
    match tag {
        "!!str" => Some(ResolvedScalar::Str),
        "!!null" => Some(ResolvedScalar::Null),
        "!!bool" => Some(ResolvedScalar::Bool(matches!(
            text.to_ascii_lowercase().as_str(),
            "y" | "yes" | "true" | "on"
        ))),
        "!!int" => Some(match resolve_plain(text) {
            ResolvedScalar::Int(n) => ResolvedScalar::Int(n),
            // #6938: yq's `parseInt64` drops every `_` before it reads the number, so
            // `!!int 1_000` is 1000, `!!int 0_8` is 8 and `!!int 1__0` is 10; wherever the `_` sits.
            // The one definition of that grammar is `spelled_int_value`, which spelled-integer
            // text already goes through. It reads `0X` too, which the core schema does not
            // (#8594).
            _ if text.contains('_') || text.starts_with("0X") => {
                spelled_int_value(text).map_or(ResolvedScalar::Str, ResolvedScalar::Int)
            }
            _ => ResolvedScalar::Str,
        }),
        "!!float" => Some(match resolve_plain(text) {
            ResolvedScalar::Float(f) => ResolvedScalar::Float(f),
            ResolvedScalar::Int(n) => ResolvedScalar::Float(n as f64),
            // #6938: Go's `ParseFloat` takes an `_` only between two digits (`!!float 1_0.5` is
            // 10.5, `1__0`, `_1` and `1_` are refused), so a misplaced one stays the text.
            _ if text.contains('_') && underscores_sit_between_digits(text) => {
                match resolve_plain(&text.replace('_', "")) {
                    ResolvedScalar::Float(f) => ResolvedScalar::Float(f),
                    ResolvedScalar::Int(_) => underscored_float_value(text)
                        .map_or(ResolvedScalar::Str, ResolvedScalar::Float),
                    _ => ResolvedScalar::Str,
                }
            }
            _ => ResolvedScalar::Str,
        }),
        // #6291: a node with an explicit tag and no value is the empty string whatever the tag
        // (`!!seq`, `!!map`, `!!binary`, `!!timestamp`, `!custom`), as in yq: the tag decides the
        // kind, so the empty text is not a null. `!!null` and the tags above answer for
        // themselves; a tag with text goes on being read as that text.
        // The non-specific tag `!` is no tag that decides a kind (#6942): yq reads the empty
        // plain scalar it marks as null, as it does untagged, so it answers no override.
        _ if is_non_specific_tag(tag) && text.is_empty() => None,
        _ if text.is_empty() => Some(ResolvedScalar::Str),
        // #6299: and a plain scalar under any other tag of the secondary handle (`!!binary`,
        // `!!set`, `!!foo`, and `!!str:`, whose `:` belongs to the tag) is its text, not what the
        // text would resolve to untagged: `!!foo 1` is the string `"1"`. A primary-handle custom
        // tag (`!foo 1`) names nothing the loader knows and resolves as the untagged text does.
        _ if tag.len() > 2 && tag.starts_with("!!") => Some(ResolvedScalar::Str),
        _ => None,
    }
}

/// Whether `text`, written as a plain scalar, needs its `!!bool` tag to be the boolean `value`
/// again (`yes`, `off`, #6292), as `True` and `false` do not.
#[doc(hidden)]
#[must_use]
pub fn bool_text_needs_tag(text: &str, value: bool) -> bool {
    !matches!(resolve_plain(text), ResolvedScalar::Bool(read) if read == value)
}

/// Whether every `_` in `text` has an ASCII digit on both sides, the placement Go's `ParseFloat`
/// accepts (#6938).
pub(crate) fn underscores_sit_between_digits(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.iter().enumerate().all(|(i, &b)| {
        b != b'_'
            || (i > 0
                && bytes[i - 1].is_ascii_digit()
                && bytes.get(i + 1).is_some_and(u8::is_ascii_digit))
    })
}

/// Returns true if a plain scalar could resolve to null or bool at all.
///
/// A cheap pre-filter for callers that only need the null/bool answer
/// (`is_null`, `is_falsy`, `as_bool`): scalars starting with a digit, sign,
/// or dot can only be numeric or string, so those callers can skip the
/// numeric parses `resolve_plain` would run just to conclude "neither".
#[must_use]
#[inline(always)]
pub fn could_be_null_or_bool(s: &str) -> bool {
    !matches!(s.as_bytes().first(), Some(b'0'..=b'9' | b'+' | b'-' | b'.'))
}

#[cfg(test)]
mod tests;
