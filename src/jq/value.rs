//! Owned JSON values for jq evaluation.
//!
//! When jq expressions construct new values (arrays, objects) or perform
//! computations, we need to materialize them into owned values rather than
//! references into the original JSON bytes.

#[cfg(not(test))]
use alloc::borrow::Cow;
#[cfg(not(test))]
use alloc::boxed::Box;
#[cfg(not(test))]
use alloc::format;
#[cfg(not(test))]
use alloc::string::{String, ToString};
#[cfg(not(test))]
use alloc::vec::Vec;
#[cfg(test)]
use std::borrow::Cow;

use core::mem::ManuallyDrop;
use core::ops::{Deref, DerefMut};

#[cfg(test)]
use indexmap::IndexMap;

use super::error::EvalError;
#[cfg(test)]
use super::escape::escape_json_body;
use super::escape::write_json_body_jq;
use super::eval::{
    jq_int_within_exact_f64_range, EvalSemantics, EvalTag, JqSemantics, YqSemantics,
};
use super::expr::Literal;

mod array_block;
pub mod field_map;
mod object_map;

pub use field_map::FieldMap;
pub use object_map::{
    CollectionKey, FlaggedOccurrences, KeyNote, KeyNotes, ObjectMapEntry, ObjectMapIntoIter,
    ObjectMapOf, OccupiedMapEntry, Occurrences, VacantMapEntry,
};

/// The keys of a [`OwnedValue::entry`]: inline SSO strings with zero heap allocation or refcount
/// traffic.
#[inline]
const fn entry_keys() -> (SharableString, SharableString) {
    (
        SharableString::from_inline_const("key"),
        SharableString::from_inline_const("value"),
    )
}

/// Recursion-depth ceiling for tree-walkers over an already-materialized
/// [`OwnedValue`] (#1005).
///
/// Guards [`OwnedValue::to_json`]/`to_json_for_reindex`/`==`/
/// `eval::compare_values`/`eval.rs`'s own `to_owned`/
/// `yq_runner::reconcile_presentation`/`output::format_json_impl`/
/// `jq_runner::print_json` (#1819 -- moved here from the stricter,
/// mismatched `eval_generic::MAX_NESTING_DEPTH`, see that function's own
/// doc comment).
///
/// Deliberately a *separate* constant from
/// [`eval_generic::MAX_NESTING_DEPTH`](super::eval_generic::MAX_NESTING_DEPTH)
/// (256), not a reuse of it: that ceiling guards cursor-to-`OwnedValue`
/// *conversion* functions (`to_owned`/`to_owned_cursor`/`cursor_to_owned`),
/// individually tuned against their own measured crash boundaries --
/// `to_owned`'s own sits between 1800-2000. (`print_json` used to share
/// that ceiling too; #1819 moved it to this one instead, since it was the
/// wrong pairing -- see this constant's "Guards" list above and
/// `print_json`'s own doc comment.) This constant's own guarded functions
/// are a different shape with different measured boundaries (debug build,
/// default 2MiB test-thread stack — the more fragile of debug/release,
/// matching how 256 was itself measured): `reconcile_presentation` crashes
/// between depth 580-600 (the tightest of this set), `format_json_impl`
/// between 650-700, `print_json` between 600-700, and `eval.rs`'s own
/// `to_owned` between 1800-2000. Reusing 256 here would be
/// wrong in the *other* direction: 256 does not clear
/// `tests/jq_recurse_depth_tests.rs`'s deliberately-pinned depth-300
/// correctness capability for `path(..)`/`path(recurse)` (#626's de-risk
/// step for `resolve_recursive_descent_sink`/`resolve_recurse`), which that test
/// exercises via the library's own `eval()` entry point and which routes
/// through `eval.rs`'s own `to_owned` — a real, tested capability of this
/// crate's public API, independent of whether the `succinctly` CLI binary's
/// own document-parsing entry point happens to hit a different, earlier
/// guard (`eval_generic::MAX_NESTING_DEPTH`, unaffected by this constant)
/// first for the same document depth.
///
/// 384, not 300: needs margin above the pinned floor for the same reason
/// `eval_generic`'s own 256 needed margin above its 200-deep `walk` floor
/// (256 is `200 * 1.28`; 384 is `300 * 1.28`, the same proportional
/// headroom) — while staying comfortably under 580, the tightest of this
/// set's measured boundaries, with margin to spare for a CI runner with a
/// smaller default stack than the dev machine this was measured on.
pub const MAX_VALUE_TREE_DEPTH: usize = 384;

/// jq's `MAX_PRINT_DEPTH` (`jv_print.c`): its writer prints anything more than this many levels
/// below the value it was handed as [`SKIPPED_TOO_DEEP`], scalars included (#5497).
///
/// Every route that renders a value as jq would -- the CLI's output, `tojson`, `tostring`, string
/// interpolation, a non-string `error` -- goes through that one writer in jq, and a document can
/// hold at most 256 nested containers, so only a value the program built reaches this.
pub const JQ_MAX_PRINT_DEPTH: usize = 256;

/// What jq's writer prints in place of a value more than [`JQ_MAX_PRINT_DEPTH`] levels down.
pub const SKIPPED_TOO_DEEP: &str = "<skipped: too deep>";

/// Panics past `max` levels of nesting.
///
/// The one place every depth-guarded recursive function in the binary
/// raises, regardless of which ceiling it's checked against (#1018) --
/// before this, [`assert_value_tree_depth`] and
/// [`eval_generic::assert_nesting_depth`](super::eval_generic::assert_nesting_depth)
/// each carried their own byte-identical `assert!` body, hardcoding a
/// different constant -- the same "duplicated predicates diverge
/// silently" shape #998 had already fixed once for three earlier copies
/// of this exact check. Both are now thin wrappers around this one,
/// parameterized by `max` instead of re-deriving the assertion.
///
/// `#[track_caller]` (and on both wrappers below) so a panic reports the
/// call site inside the actual `_at_depth` recursive function that
/// overflowed, not this shared body's own line -- otherwise every one of
/// the ~15 guarded call sites collapses to the same file:line, making a
/// crash report impossible to attribute without a full backtrace (#1020
/// code review).
#[track_caller]
pub fn assert_depth(depth: usize, max: usize) {
    assert!(depth < max, "{}", nesting_depth_exceeded_message(max));
}

/// The message every depth-limit guard reports past `max` levels of nesting.
///
/// Shared by every guard -- panicking (`assert_depth`) or checked
/// ([`eval_generic::check_nesting_depth`](super::eval_generic::check_nesting_depth),
/// `jq_runner.rs`'s `print_json`) -- so a wording change can't drift
/// between the forms the way two independent copies of this exact string
/// already did once before being consolidated into `assert_depth` (#998).
pub fn nesting_depth_exceeded_message(max: usize) -> String {
    format!("nesting depth exceeds limit of {max}")
}

/// Panics past [`MAX_VALUE_TREE_DEPTH`] levels of nesting (#1005).
///
/// See that constant's own doc comment for why this exists as a second,
/// independently-tuned ceiling alongside
/// [`eval_generic::assert_nesting_depth`](super::eval_generic::assert_nesting_depth).
///
/// Past 384 levels, under [`with_value_depth_on_stack_floor`](super::with_value_depth_on_stack_floor),
/// the bound is the native-stack floor instead (#5554), and the panic says so.
#[track_caller]
#[inline]
pub fn assert_value_tree_depth(depth: usize) {
    if depth >= MAX_VALUE_TREE_DEPTH {
        assert_value_tree_depth_past_constant();
    }
}

/// [`assert_value_tree_depth`] past [`MAX_VALUE_TREE_DEPTH`]: out of line, so the walks below the
/// constant compare once and branch, as they did before the floor (#5554).
#[cold]
#[inline(never)]
#[track_caller]
fn assert_value_tree_depth_past_constant() {
    assert!(
        super::eval::value_depth_on_stack_floor(),
        "{}",
        value_tree_depth_exceeded_message()
    );
}

/// What a walk refused past the value-tree bound reports (#5554): the constant's message, or
/// [`STACK_FLOOR_NESTING_MESSAGE`] where the bound is the native-stack floor.
pub fn value_tree_depth_exceeded_message() -> String {
    if super::eval::value_depth_floor_armed() {
        STACK_FLOOR_NESTING_MESSAGE.to_string()
    } else {
        nesting_depth_exceeded_message(MAX_VALUE_TREE_DEPTH)
    }
}

/// The refusal of a walk over a built value once the native-stack floor is spent (#5554).
///
/// Raised under [`with_value_depth_on_stack_floor`](super::with_value_depth_on_stack_floor). It
/// quotes no depth: where it fires depends on the stack the thread has and what each level costs.
pub const STACK_FLOOR_NESTING_MESSAGE: &str = "nesting depth exceeds limit of the native stack";

/// [`assert_value_tree_depth`]'s checked twin (#2850), the same relationship
/// [`eval_generic::check_nesting_depth`](super::eval_generic::check_nesting_depth)
/// already has to [`eval_generic::assert_nesting_depth`](super::eval_generic::assert_nesting_depth)
/// -- for `lazy.rs`'s `JqValue::try_materialize`, a CLI-output-boundary
/// caller rather than the evaluator's own hot recursion, where a panic stays
/// deliberate. Since #3261, also reached from inside a running filter
/// (`to_json_for_reindex`'s per-node check), so this has to be
/// [`EvalError::resource_limit`] like every other succinctly-only cap
/// (#2132) rather than a plain [`EvalError::new`] -- `MAX_VALUE_TREE_DEPTH`
/// has no jq counterpart, so a `try`/`catch`/`?` written against jq
/// semantics cannot have meant "accept a truncated value here either" (the
/// same `[range(100001)?]` reasoning #2089/#2132 already established for
/// every other internal ceiling).
///
/// Past 384 levels it defers to the native-stack floor the way [`assert_value_tree_depth`] does
/// (#5554).
#[inline]
pub fn check_value_tree_depth(depth: usize) -> Result<(), EvalError> {
    if depth < MAX_VALUE_TREE_DEPTH {
        Ok(())
    } else {
        check_value_tree_depth_past_constant()
    }
}

/// [`check_value_tree_depth`] past [`MAX_VALUE_TREE_DEPTH`], out of line like
/// [`assert_value_tree_depth_past_constant`].
#[cold]
#[inline(never)]
fn check_value_tree_depth_past_constant() -> Result<(), EvalError> {
    if super::eval::value_depth_on_stack_floor() {
        Ok(())
    } else {
        Err(EvalError::resource_limit(
            value_tree_depth_exceeded_message(),
        ))
    }
}

/// The parsed value backing a [`OwnedValue::NumberLiteral`], kept separate
/// from the source text so arithmetic/comparison can read it without
/// touching the `Box<str>`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum NumberRepr {
    Int(i64),
    Float(f64),
}

impl NumberRepr {
    /// Whether this is the float repr: the one definition the JSON writers ask with, since the
    /// same literal text (`08`) is a float from a YAML document and an integer under `!!int`
    /// (#6899).
    #[must_use]
    pub fn is_float(&self) -> bool {
        matches!(self, Self::Float(_))
    }
}

/// Try `i64` first, fall back to `f64` -- the one definition of "how does a
/// number string decide between the two representations," shared by
/// [`OwnedValue::from_number_literal_boxed`], [`OwnedValue::from_number_bytes`],
/// and `parser.rs`'s `fold_index_key` so they can't silently diverge.
///
/// The `f64` arm is the **plain**, correctly-rounded parse -- real yq's
/// number model (Go's `strconv.ParseFloat`). jq mode reads a literal's
/// double differently once it carries more than 17 significant digits
/// (#2936), so every funnel that materializes a literal for the evaluator
/// goes through [`parse_i64_or_f64_in`] with its mode instead; this
/// mode-less form is for the callers whose text can never exceed 17
/// significant digits (a float's own shortest round-trip rendering,
/// `from_document_float`), yq's own `from_number_literal_plain`, and the
/// `Literal` constructor tests build with.
pub(crate) fn parse_i64_or_f64(s: &str) -> Option<NumberRepr> {
    if let Some(i) = parse_i64_exact(s) {
        Some(NumberRepr::Int(i))
    } else if let Ok(f) = s.parse::<f64>() {
        Some(NumberRepr::Float(f))
    } else {
        None
    }
}

/// `s.parse::<i64>().ok()`, exactly (#7287): an optional `+` or `-`, then one or more ASCII
/// digits and nothing else, in `i64`'s range. It answers `None` at the first byte that is not a
/// digit, where `i64`'s `FromStr` builds an error first, and every fraction and exponent a number
/// funnel reads (`3.141593`, `1e2`) stops there one or two bytes in.
/// `parse_i64_exact_matches_from_str` checks it against `FromStr`.
#[inline]
pub(crate) fn parse_i64_exact(s: &str) -> Option<i64> {
    let bytes = s.as_bytes();
    let (negative, digits) = match bytes.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, bytes),
    };
    if digits.is_empty() {
        return None;
    }
    // Up to 18 ASCII digits (`999_999_999_999_999_999`) cannot overflow `i64`
    // in either sign, avoiding two checked-arithmetic branches per digit on
    // virtually all JSON integers.
    if digits.len() <= 18 {
        let mut value: i64 = 0;
        for &byte in digits {
            let digit = byte.wrapping_sub(b'0');
            if digit > 9 {
                return None;
            }
            value = value * 10 + i64::from(digit);
        }
        return Some(if negative { -value } else { value });
    }
    let mut value: i64 = 0;
    for &byte in digits {
        let digit = byte.wrapping_sub(b'0');
        if digit > 9 {
            return None;
        }
        value = value.checked_mul(10)?;
        value = if negative {
            value.checked_sub(i64::from(digit))?
        } else {
            value.checked_add(i64::from(digit))?
        };
    }
    Some(value)
}

/// A number literal's spelling without its sign.
pub(crate) fn literal_magnitude(text: &str) -> &str {
    text.strip_prefix('-')
        .or_else(|| text.strip_prefix('+'))
        .unwrap_or(text)
}

/// Whether a number literal's decimal is zero, whatever its double: every
/// mantissa digit is `0` (`0.00e5`, not `1e-400`).
pub(crate) fn literal_is_zero(magnitude: &str) -> bool {
    magnitude
        .split(['e', 'E'])
        .next()
        .is_some_and(|mantissa| mantissa.bytes().all(|b| b == b'0' || b == b'.'))
}

/// jq 1.8's `_negate` of a number literal (#7453): the negated decimal, still
/// a literal, so it keeps every digit and compares exactly (jqlang/jq#3242,
/// which fixed jq 1.7.1 turning the operand into a double, jqlang/jq#2704).
/// `decNumberMinus` computes `0 - x`, so a zero of either sign negates to
/// positive zero with its spelling otherwise kept (`-0` is `0`, `-0.0` is
/// `0.0`). Zero is the decimal's, not the double's: `1e-400` negates to
/// `-1E-400`. `None` for a NaN, which has no decimal to negate.
pub(crate) fn jq_negated_literal(repr: NumberRepr, text: &str) -> Option<(NumberRepr, String)> {
    if matches!(repr, NumberRepr::Float(f) if f.is_nan()) {
        return None;
    }
    let magnitude = literal_magnitude(text);
    // #7924: zero as decNumber holds it, so `1e-1999999999` (rounded to zero) negates to zero too.
    let zero = literal_rounds_to_zero(magnitude);
    let spelled = if zero || text.starts_with('-') {
        magnitude.to_string()
    } else {
        format!("-{magnitude}")
    };
    // The negated text parses to the negated repr (`jq_literal_text_to_f64` is
    // sign-symmetric), except where `i64`'s range is not, so two magnitudes
    // take the parse: `i64::MIN`, whose magnitude no `i64` holds, and a
    // `Float` of 2^63, whose negation may be spelled `-9223372036854775808`,
    // which is `i64::MIN` (#7725: a `Float` there disagreed with a fresh
    // parse of its own text). `9223372036854775809` rounds to the same
    // double, and its negation stays a `Float`.
    let repr = match repr {
        NumberRepr::Int(_) if zero => NumberRepr::Int(0),
        NumberRepr::Float(_) if zero => NumberRepr::Float(0.0),
        NumberRepr::Int(n) => match n.checked_neg() {
            Some(n) => NumberRepr::Int(n),
            None => parse_i64_or_f64_in::<JqSemantics>(&spelled)?,
        },
        NumberRepr::Float(f) if f == -(i64::MIN as f64) => {
            parse_i64_or_f64_in::<JqSemantics>(&spelled)?
        }
        NumberRepr::Float(f) => NumberRepr::Float(-f),
    };
    Some((repr, spelled))
}

/// [`parse_i64_or_f64`] under `S`'s number model (#2936): the `Int` arm is
/// the exact `i64` in both modes (jq widens it through
/// [`jq_literal_int_to_f64`] only when arithmetic reads it, #2906), and the
/// `f64` arm -- every fraction, every exponent form, and every integer too
/// big for `i64` -- is jq's 17-digit-rounded double
/// ([`jq_literal_text_to_f64`]) when `EvalSemantics::DECNUMBER_LITERALS`
/// and the plain parse otherwise.
pub(crate) fn parse_i64_or_f64_in<S: EvalSemantics>(s: &str) -> Option<NumberRepr> {
    if let Some(i) = parse_i64_exact(s) {
        return Some(NumberRepr::Int(i));
    }
    let f = if S::DECNUMBER_LITERALS {
        jq_literal_text_to_f64(s)?
    } else {
        s.parse::<f64>().ok()?
    };
    Some(NumberRepr::Float(f))
}

/// A document number's double under `S`'s number model, read straight from
/// its source bytes without materializing an `OwnedValue` (#2936).
///
/// The cursor-level builtins (`length`, `isnan`/`isinfinite`/`isnormal`,
/// `normals`/`finites`, `strftime`'s timestamp, `implode`'s codepoints and
/// every libm function through `get_float_value`) and the generic
/// materializer's lenient-span fallback read a number's value without ever
/// building an `OwnedValue`, so
/// [`OwnedValue::from_number_bytes`]'s mode-aware parse never runs for them.
/// This is their one accessor: in jq mode, whatever `bytes` spell that
/// [`jq_literal_text_to_f64`] reads as a decimal -- RFC 8259, the lenient
/// spellings the funnels preserve, and the ones they do not (a yq-mode
/// bare trailing dot, `14455058590201385605.`, which jq still rounds
/// like any other literal) -- is rounded to 17 significant digits like
/// every other entry point; anything else -- a bridge token, a decNumber
/// word, a malformed span -- falls through to `fallback`, the caller's own
/// mode-less read (`JsonNumber::as_f64`, `V::as_f64`). yq mode always takes
/// the fallback, which is Go's correctly-rounded parse already.
///
/// #2937 needs the same site set for its `Int` widening; add that arm here
/// rather than at each caller.
pub(crate) fn document_number_f64<S: EvalSemantics>(
    bytes: &[u8],
    fallback: impl FnOnce() -> Option<f64>,
) -> Option<f64> {
    if S::DECNUMBER_LITERALS {
        if let Ok(text) = core::str::from_utf8(bytes) {
            return document_number_text_f64::<S>(text, fallback);
        }
    }
    fallback()
}

/// [`document_number_f64`] of a number's text that is already a `&str`: the same answer, without
/// a second UTF-8 pass over bytes the caller has decoded once (#7315). A math builtin read each
/// document number's span three times through `str::from_utf8`, 12.5% of `[.numbers[] | floor]`'s
/// instructions on 699,050 numbers.
pub(crate) fn document_number_text_f64<S: EvalSemantics>(
    text: &str,
    fallback: impl FnOnce() -> Option<f64>,
) -> Option<f64> {
    if S::DECNUMBER_LITERALS {
        if let Some(f) = jq_literal_text_to_f64(text) {
            return Some(f);
        }
    }
    fallback()
}

/// The number of significant decimal digits in a number literal's text
/// (leading zeros before the first nonzero digit do not count, trailing
/// zeros do -- `007.500` is 4, `1e400` is 1, `0.000` is 0), stopping at
/// the first byte that is not part of the mantissa. Cheap enough to gate
/// every document number: no allocation, one pass over at most the
/// mantissa.
fn significant_digit_count(text: &str) -> usize {
    let mut count = 0usize;
    let mut seen_nonzero = false;
    for &b in text.as_bytes() {
        match b {
            b'0' if !seen_nonzero => {}
            b'0'..=b'9' => {
                seen_nonzero = true;
                count += 1;
            }
            b'+' | b'-' | b'.' => {}
            _ => break,
        }
    }
    count
}

/// Convert a number *literal*'s text to `f64` the way real jq 1.7.1 does
/// (#2936): the sibling of [`jq_literal_int_to_f64`] for every literal that
/// is not an exact `i64` -- a fraction, an exponent form, or an integer
/// past `i64`'s range.
///
/// jq keeps the parsed decNumber and converts it to a double only when
/// something reads it (`jvp_literal_number_to_double`, `src/jv.c`):
/// `decNumberReduce` under a `DEC_INIT_DECIMAL64` context with `digits`
/// raised to 17 (`DEC_NUBMER_DOUBLE_PRECISION`, round-half-even),
/// `decNumberToString`, then a correctly-rounded `strtod`. So the decimal
/// value is first rounded to 17 significant digits, half-even on the
/// 18th, and only that shorter number is rounded to the nearest double.
/// Rust's `str::parse::<f64>` is a single correct rounding of the whole
/// literal, and the two disagree whenever the 17-digit intermediate sits on
/// the other side of a double's rounding boundary -- on 2-6% of random
/// 18-30-digit literals (measured against `/usr/bin/jq` over 4000 seeded
/// cases, 4000/4000 matching this model):
///
/// ```text
/// 2.7293109604053567083 + 0      jq: 2.7293109604053565    plain: 2.729310960405357
/// 2.4703282292062327209e-324 + 0 jq: 0                     plain: 5e-324
/// 1.797693134862315808e308       jq: finite (DBL_MAX)      plain: infinite
/// ```
///
/// A literal with at most 17 significant digits is unchanged by the
/// intermediate rounding, so it takes the plain parse straight away --
/// which is nearly every document number. That gate is two-tiered because
/// this sits on the per-number hot path of every materialization: a text of
/// at most 17 *bytes* cannot hold 18 significant digits and skips even the
/// digit count (an interleaved A/B read +5-8% on a 4 MB array of
/// 8-digit floats with the count alone, neutral with the length check in
/// front of it); only a longer text is counted. The slow path runs on a
/// stack buffer -- the first 18 significant digits, a "nonzero digits
/// beyond" flag, and the spelled `d.ddd…e±x` -- with no allocation, since a
/// document of 18-22-digit literals materializes every one of them through
/// here (measured: a `Vec`+`String` version cost +37-60% on such a document,
/// this one is what the A/B on the PR records). `Emax`/`Emin` of the
/// DECIMAL64 context (`384`/`-383`) are not modelled: every finite double
/// lies inside that range, and a literal outside it is infinite or zero
/// after the final parse either way (`1.00000000000000000001e400` and
/// `e-390` are pinned). Accepts every spelling the literal funnels store,
/// the lenient ones included (`.5`, `007.5`, `1.e5`, a leading `-`); `None`
/// only when the text is not a number at all, which no funnel hands it.
///
/// Sign-symmetric by construction (the sign is peeled first and re-applied
/// last), which is what lets the parser's unary-minus fold negate a
/// rounded magnitude rather than re-round the negated text.
///
/// yq mode never calls this: real yq parses with Go's correctly-rounded
/// `ParseFloat`, which the plain parse already is.
pub(crate) fn jq_literal_text_to_f64(text: &str) -> Option<f64> {
    const DOUBLE_PRECISION_DIGITS: usize = 17;
    // A text of at most 17 bytes cannot carry 18 significant digits; a
    // longer one might (`0.0000000000000001` is 18 bytes and one digit), so
    // it is counted before the slow path is committed to.
    if text.len() <= DOUBLE_PRECISION_DIGITS
        || significant_digit_count(text) <= DOUBLE_PRECISION_DIGITS
    {
        return text.parse::<f64>().ok();
    }
    let bytes = text.as_bytes();
    let (negative, mut i) = match bytes.first() {
        Some(b'-') => (true, 1),
        Some(b'+') => (false, 1),
        _ => (false, 0),
    };
    // Walk the mantissa once, keeping the first 18 significant digits (17
    // to keep, one to round on) and whether anything nonzero follows them.
    // `exponent10` is the power of ten the *last kept digit* sits at once
    // the fraction and the exponent part are accounted for.
    let mut kept = [0u8; DOUBLE_PRECISION_DIGITS + 1];
    let mut kept_len = 0usize;
    let mut tail_nonzero = false;
    let mut seen_nonzero = false;
    let mut exponent10: i64 = 0;
    let mut in_fraction = false;
    let mut any_digit = false;
    while i < bytes.len() {
        match bytes[i] {
            b'.' if !in_fraction => in_fraction = true,
            d @ b'0'..=b'9' => {
                any_digit = true;
                if !seen_nonzero && d == b'0' {
                    // A leading zero contributes nothing to the digits and
                    // only moves the point when it is in the fraction.
                    if in_fraction {
                        exponent10 -= 1;
                    }
                } else {
                    seen_nonzero = true;
                    if kept_len < kept.len() {
                        kept[kept_len] = d;
                        kept_len += 1;
                        if in_fraction {
                            exponent10 -= 1;
                        }
                    } else {
                        // Past the 18th digit: an integer-part digit scales
                        // the kept digits up by ten, a fraction digit does
                        // not move them at all.
                        if !in_fraction {
                            exponent10 += 1;
                        }
                        tail_nonzero |= d != b'0';
                    }
                }
            }
            _ => break,
        }
        i += 1;
    }
    if !any_digit {
        return None; // patchcov: coverage tolerate-line reason="unreachable by construction: the slow path is entered only after `significant_digit_count` found 18+ digits over the same mantissa bytes this loop walks (#2936)"
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        // The exponent must be a sign and at least one digit, and nothing
        // may follow it: a malformed span (`…901e`, `…5e5e5`) is not a
        // number here any more than it is to `str::parse`, so the funnels'
        // lossy fallback still answers #966's `null` for it rather than a
        // fabricated value (code review of #2936). `parse_literal_exponent`
        // saturates an over-long digit string; clamp far beyond any
        // double's range so the arithmetic below cannot overflow.
        let exp_text = &text[i + 1..];
        let exp_digits = exp_text.strip_prefix(['+', '-']).unwrap_or(exp_text);
        if exp_digits.is_empty() || !exp_digits.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        exponent10 += parse_literal_exponent(exp_text)
            .value()
            .clamp(-(1 << 40), 1 << 40) as i64;
    } else if i < bytes.len() {
        // Trailing bytes the mantissa loop stopped on (`1.2.3`, `1-2`):
        // not a number.
        return None;
    }
    if kept_len == 0 {
        return Some(if negative { -0.0 } else { 0.0 }); // patchcov: coverage tolerate-line reason="unreachable by construction: 18+ significant digits were counted, so at least one nonzero digit was kept (#2936)"
    }
    // Round half-even on the 18th digit and everything after it.
    if kept_len > DOUBLE_PRECISION_DIGITS {
        let round_digit = kept[DOUBLE_PRECISION_DIGITS];
        kept_len = DOUBLE_PRECISION_DIGITS;
        exponent10 += 1;
        let round_up = match round_digit {
            b'6'..=b'9' => true,
            b'5' => tail_nonzero || (kept[DOUBLE_PRECISION_DIGITS - 1] - b'0') % 2 == 1,
            _ => false,
        };
        if round_up {
            let mut j = kept_len;
            loop {
                if j == 0 {
                    // `999…9` carried all the way out: a single `1`, one
                    // place higher.
                    kept[0] = b'1';
                    kept_len = 1;
                    exponent10 += DOUBLE_PRECISION_DIGITS as i64;
                    break;
                }
                j -= 1;
                if kept[j] == b'9' {
                    kept[j] = b'0';
                } else {
                    kept[j] += 1;
                    break;
                }
            }
        }
    }
    // Spell `d.ddd…e<exp>` into a stack buffer: the exponent of the leading
    // digit is `exponent10 + kept_len - 1`. Clamped so the buffer fits and
    // the parse saturates to infinity or zero exactly as `strtod` would.
    let leading_exponent = (exponent10 + kept_len as i64 - 1).clamp(-99_999, 99_999);
    let mut spelled = [0u8; 32];
    let mut n = 0usize;
    if negative {
        spelled[n] = b'-';
        n += 1;
    }
    spelled[n] = kept[0];
    n += 1;
    if kept_len > 1 {
        spelled[n] = b'.';
        n += 1;
        spelled[n..n + kept_len - 1].copy_from_slice(&kept[1..kept_len]);
        n += kept_len - 1;
    }
    spelled[n] = b'e';
    n += 1;
    let mut exp = leading_exponent;
    if exp < 0 {
        spelled[n] = b'-';
        n += 1;
        exp = -exp;
    }
    let mut digits = [0u8; 6];
    let mut d = 0usize;
    loop {
        digits[d] = b'0' + (exp % 10) as u8;
        d += 1;
        exp /= 10;
        if exp == 0 {
            break;
        }
    }
    while d > 0 {
        d -= 1;
        spelled[n] = digits[d];
        n += 1;
    }
    core::str::from_utf8(&spelled[..n])
        .ok()?
        .parse::<f64>()
        .ok()
}

/// Convert an integer *literal* to `f64` the way real jq 1.7.1 does (#2906);
/// [`jq_literal_text_to_f64`] is the same rule for every literal that is
/// not an exact `i64` (#2936).
///
/// jq keeps every parsed number -- program text, document input,
/// `tonumber`, `fromjson`, `--argjson` -- as an exact `decNumber` literal,
/// and converts it to a double only when arithmetic first reads it
/// (`jvp_literal_number_to_double`, `src/jv.c`): `decNumberReduce` under a
/// `DEC_INIT_DECIMAL64` context whose `digits` is raised to 17
/// (`DEC_NUBMER_DOUBLE_PRECISION`, round-half-even), `decNumberToString`,
/// then a correctly-rounded `strtod`. That is a *double* rounding: the
/// literal's decimal value is first rounded to 17 significant decimal
/// digits, and only that shorter number is rounded to the nearest double.
/// A plain `n as f64` rounds the exact integer once, and the two disagree
/// whenever the 17-digit intermediate sits on the other side of a
/// double's rounding boundary -- `869389897822472004` (18 digits) becomes
/// `869389897822472000`, whose nearest double is `869389897822471936`
/// (a tie, resolved to even), where the exact integer's nearest double is
/// `869389897822472064`.
///
/// A decimal integer below `10^17` has at most 17 significant digits, so
/// the intermediate rounding is the identity there and this is exactly
/// `n as f64`; only 18- and 19-digit magnitudes are ever changed. The
/// rounding unit is `10` for 18 digits and `100` for 19 (an `i64`'s
/// magnitude is at most `2^63`, 19 digits), the tie rule is half-even on
/// the kept digit, and `q * unit` cannot overflow a `u64` (at most
/// `2^63 + 100`). The final `u64 as f64` is Rust's correctly-rounded
/// integer-to-float conversion, which is what `strtod` produces for a
/// decimal string of at most 17 digits, so no float arithmetic happens
/// before the last step.
///
/// **This treats every jq-mode `Int` as a literal when it widens one for
/// arithmetic.** (Comparison reads a bare `Int` as computed, #6275, and
/// widens it the same way.) That is sound for the `Int`s that are *not* literals: `+`/`-`/`*` already return a `Float` for
/// anything past `2^53` (`jq_checked_int_arith`, #2631) and `%` does the
/// same (`jq_f64_backed_int`); an `Int` that came *from* a double
/// (`floor`/`ceil`/`round`/`trunc`'s own result, `length`'s magnitude, `%`'s
/// truncating operands) is now *always* `<= 2^53` by construction
/// (`integral_f64_result`/`numeric_length_owned`, #2937 -- past that bound
/// those builtins return a `Float` instead), so this function is provably
/// the identity for them regardless of the 17-digit-rounding argument
/// below; unary minus produces the exact negation of a literal, and this
/// function is sign-symmetric; and the reindex bridge re-bakes an `Int` as
/// a `NumberLiteral` of the same value. For a literal proper (the case this
/// function actually exists for), doubles are at least 16 apart on
/// `[10^17, 10^18)` and at least 128 apart above `10^18`, while the
/// 17-digit rounding moves a value by at most 5 or 50, so it rounds
/// straight back to the double it started as. `range` walks jq's doubles past
/// `2^53` (#7731) and emits no exact `i64` there but its own `from`.
///
/// yq mode never calls this: real yq's arithmetic is exact `int64`, so its
/// `Int`-to-`f64` widening stays a plain cast (`int_to_f64`).
pub(crate) fn jq_literal_int_to_f64(n: i64) -> f64 {
    const TEN_POW_17: u64 = 100_000_000_000_000_000;
    const TEN_POW_18: u64 = 1_000_000_000_000_000_000;
    let magnitude = n.unsigned_abs();
    if magnitude < TEN_POW_17 {
        return n as f64;
    }
    let unit = if magnitude < TEN_POW_18 { 10 } else { 100 };
    let (quotient, remainder) = (magnitude / unit, magnitude % unit);
    let round_up = remainder > unit / 2 || (remainder == unit / 2 && quotient & 1 == 1);
    let rounded = ((quotient + u64::from(round_up)) * unit) as f64;
    if n < 0 {
        -rounded
    } else {
        rounded
    }
}

/// Widen an `Int` operand to `f64` for *arithmetic* under `S`'s number
/// model: jq's literal rounding ([`jq_literal_int_to_f64`]) when
/// `EvalSemantics::DECNUMBER_LITERALS`, otherwise the plain cast real yq's
/// `int64`-to-`float64` conversion amounts to. (jq-mode comparison has its
/// own rule, [`jq_numeric_cmp`]: two literals never widen at all, and a bare
/// `Int` is a computed double there, #6275.)
#[inline]
pub(crate) fn int_to_f64<S: EvalSemantics>(n: i64) -> f64 {
    if S::DECNUMBER_LITERALS {
        jq_literal_int_to_f64(n)
    } else {
        n as f64
    }
}

/// Canonicalize a non-exponent literal's insignificant leading zero/`+`
/// (#1224, mirroring #1180's identical fix for the exponent-notation
/// mantissa path -- `split_mantissa`/`normalize_extreme_literal_mantissa`
/// below), for `format_number_jq_compat`'s own two non-exponent branches --
/// one shared definition rather than two hand-copied ones, per the #106
/// "duplicated predicates diverge silently" lesson in `CLAUDE.md`.
///
/// A leading `-` is always kept, including when every remaining digit is
/// zero (`-000` -> `-0`), matching real jq's own negative-zero
/// preservation (oracle-verified: `echo -000 | jq .` -> `-0`); a leading
/// `+` is always dropped entirely, matching jq's own canonical output
/// never emitting one (oracle-verified: `echo +007 | jq .` -> `7`). Only
/// the *integer* part (before any `.`) ever loses a digit -- the
/// fractional part, trailing zeros included, is untouched, matching this
/// module's own trailing-zero-preservation rule. A leading-dot spelling
/// (`.5`) has an empty integer part to begin with, which strips to the
/// same canonical `"0"` a `007`-style one does (oracle-verified: `echo
/// 007.5 | jq .` -> `7.5`, `echo .5 | jq .` -> `0.5`) -- so this also
/// subsumes #1171's separate leading-dot-gets-a-`0`-prefix rule, rather
/// than needing its own case.
fn strip_insignificant_leading_zero_and_plus(s: &str) -> String {
    // `strip_leading_sign` (#1304 code review): this was a fourth copy of
    // the same "peel `-`, else peel `+`" shape `strip_leading_sign` was
    // introduced to consolidate, left behind in the very pass meant to
    // close that gap.
    let (negative, rest) = strip_leading_sign(s);
    let sign = if negative { "-" } else { "" };
    let (int_part, frac_part) = match rest.split_once('.') {
        Some((i, f)) => (i, Some(f)),
        None => (rest, None),
    };
    let canonical_int = match int_part.trim_start_matches('0') {
        "" => "0",
        trimmed => trimmed,
    };
    match frac_part {
        Some(f) => format!("{sign}{canonical_int}.{f}"),
        None => format!("{sign}{canonical_int}"),
    }
}
/// Whether [`format_number_jq_compat`] would return `raw` byte-for-byte,
/// so a writer can echo the source span instead of allocating a `String`
/// per number (#2206).
///
/// The M2 streaming path re-renders every number through
/// `format_number_jq_compat`, which allocates unconditionally -- even for
/// the overwhelmingly common case of a number that is *already* in jq's
/// canonical form and comes back unchanged. On a 10 MB document that is
/// several hundred thousand allocations, and it is what kept `-c .data`
/// from reaching the raw-echo fast path's speed (measured: the echo path
/// renders the same document 4x faster).
///
/// Deliberately conservative -- it answers "certainly unchanged", never
/// "probably". Anything with an exponent, a leading `+`, an insignificant
/// leading zero, an absent integer part (`.5`, #1171), or a `0.` followed by
/// enough zeros that decNumber writes it in scientific notation (`0.0000001`
/// -> `1E-7`, #3212) returns `false` and takes the full formatter, so a
/// `true` here is always safe to echo.
///
/// Kept adjacent to the formatter it predicts, and pinned against it by
/// `is_jq_canonical_number_agrees_with_the_formatter_2206`, which asserts
/// the two agree on every spelling in the formatter's own test corpus --
/// the "duplicated predicates diverge silently" hazard (`CLAUDE.md`, #106)
/// applies squarely to a fast-path predicate that restates a formatter's
/// rules.
#[must_use]
pub fn is_jq_canonical_number(raw: &[u8]) -> bool {
    // One pass that answers *both* questions the writer needs -- "is this a
    // valid RFC 8259 number" and "would the formatter hand back these exact
    // bytes" -- so a `true` lets the caller skip `is_valid_number` *and*
    // `format_number_jq_compat` together.
    //
    // Answering only the second (#2206's first attempt) is worth nothing:
    // the caller still has to run `is_valid_number` for the lenient spans,
    // and a second full scan costs more than the allocation it saves --
    // measured at +1.3% to +2.0% on a 7950X, i.e. a net loss. The scan, not
    // the allocation, is the expensive half.
    //
    // An exponent (or trailing junk like `1.2.3`) leaves the canonical set:
    // the formatter has its own reformatting path for exponents, so the
    // canonical prefix must be the whole of `raw`.
    jq_canonical_number_prefix(raw) == Some(raw.len())
}

/// Where a greedy left-to-right parse of `-?(0|[1-9][0-9]*)(\.[0-9]+)?`
/// over `raw` stops, if that parse satisfies [`is_jq_canonical_number`]'s
/// rules; `None` when it does not (no integer part, a `.` with no digit
/// after it, or the `0.000000x` spellings decNumber writes in scientific
/// notation).
///
/// This is *not* the longest canonical prefix: a `.` commits the parse to
/// a fraction, so `1.x` and `1.e5` answer `None` although `1` alone would
/// be canonical. Both callers only ever ask whether the parse covers a
/// whole token, where the two readings agree.
///
/// [`is_jq_canonical_number`] is this prefix being all of `raw`. The JSON
/// canonical-compact scan (`src/json/light.rs`, #3167) reads the prefix off
/// the document directly and checks the byte after it, so it recognises a
/// number in one pass instead of finding the greedy span first and then
/// re-reading it here: one definition of "canonical", two ways to ask.
// `inline(always)`: the scan's call is per number, usually a one- or
// two-byte token, where an out-of-line call cost as much as the scan
// (33 Ir per single-digit number on a 7950X, #3167).
#[inline(always)]
#[must_use]
pub(crate) fn jq_canonical_number_prefix(raw: &[u8]) -> Option<usize> {
    let mut i = 0usize;
    let n = raw.len();
    if i < n && raw[i] == b'-' {
        i += 1;
    }
    // Integer part: `0` alone, or a non-zero leading digit. Both RFC 8259's
    // rule and the canonical form the formatter would produce -- `007` and
    // `+7` fail here, which is exactly when the formatter rewrites them.
    let int_start = i;
    if i < n && raw[i] == b'0' {
        i += 1;
    } else {
        while i < n && raw[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i == int_start {
        return None;
    }
    // Fraction: a `.` must be followed by at least one digit. `1.` is a
    // scanner-lenient span RFC 8259 rejects and the `from_number_bytes`
    // fallback rewrites to `1`, so it must not reach the echo.
    if i < n && raw[i] == b'.' {
        i += 1;
        let frac_start = i;
        while i < n && raw[i].is_ascii_digit() {
            i += 1;
        }
        if i == frac_start {
            return None;
        }
        // decNumber writes `0.` followed by 6+ zeros and a digit, or by 7+
        // zeros alone, in scientific notation (`1E-7`, `0E-7`), which the
        // formatter reproduces (`plain_decimal_scientific`, #3212). Only an
        // integer part of `0` can get there.
        if raw[int_start] == b'0' {
            let frac = &raw[frac_start..i];
            let zeros = frac.iter().take_while(|&&b| b == b'0').count();
            if zeros >= 6 && !(zeros == 6 && frac.len() == 6) {
                return None;
            }
        }
    }
    Some(i)
}

/// decNumber's to-scientific-string for a plain decimal literal (no
/// exponent, a `.` present) -- `Some` exactly when it picks scientific
/// notation, which jq 1.7.1 then prints (#3212).
///
/// The literal's coefficient is its digits with leading zeros dropped (`0`
/// if none remain) and its exponent is minus the fraction's length; the
/// adjusted exponent is `exponent + coefficient digits - 1`. decNumber
/// writes plain notation when the exponent is at most 0 and the adjusted
/// exponent at least -6 -- a plain decimal's exponent is never positive, so
/// only the second test can fail -- and otherwise one digit, the rest after
/// a point, then `E` and the adjusted exponent. Trailing zeros are digits of
/// the coefficient and survive, as in jq: `0.000000100` -> `1.00E-7`. All on
/// the digit string, so no length or magnitude reaches an `f64`
/// (`0.` + 200,000 zeros + `1` -> `1E-200001`).
fn plain_decimal_scientific(s: &str) -> Option<String> {
    let (negative, unsigned) = strip_leading_sign(s);
    let (int_part, frac_part) = unsigned.split_once('.')?;
    // A nonzero (or non-digit) integer digit means an adjusted exponent of
    // at least 0: the common case, answered without scanning the fraction.
    if int_part.bytes().any(|b| b != b'0') {
        return None;
    }
    let leading = frac_part.bytes().take_while(|&b| b == b'0').count();
    // Coefficient digits with leading zeros dropped, `0` when none remain.
    let digits = if leading == frac_part.len() {
        "0"
    } else {
        &frac_part[leading..]
    };
    let exponent = -i64::try_from(frac_part.len()).ok()?;
    let adjusted = exponent + i64::try_from(digits.len()).ok()? - 1;
    if adjusted >= -6 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut out = String::with_capacity(digits.len() + 24);
    if negative {
        out.push('-');
    }
    out.push_str(&digits[..1]);
    if digits.len() > 1 {
        out.push('.');
        out.push_str(&digits[1..]);
    }
    out.push('E');
    out.push_str(&adjusted.to_string());
    Some(out)
}

/// Format a raw JSON number string the way jq itself would print it.
///
/// This is jq's number formatting, not a verbatim echo of `raw`: jq always
/// renders a number through its own canonical algorithm, so `jq -c .` on
/// `1e100` prints `1E+100`, not the `1e100` the document actually contains.
/// `OwnedValue::NumberLiteral` keeps the raw text so this can be derived
/// on demand (Rust's own `f64`/`i64` `Display` can't reproduce it -- that
/// mismatch is issue #387).
///
/// - Integers: output as-is, except an insignificant leading zero/`+` is
///   stripped (`007` -> `7`, `+7` -> `7`; #1224, only reachable via a
///   directly-constructed `NumberLiteral` -- see `is_valid_number`'s own
///   gate, which never lets this spelling through the document/query
///   input paths)
/// - Floats with trailing zeros: preserve them (`0.10` -> `0.10`); an
///   insignificant leading zero/`+` in the integer part is stripped the
///   same way integers are (`007.10` -> `7.10`)
/// - Unless decNumber's adjusted exponent falls below -6, which only a `0.`
///   followed by 6+ zeros can reach: then scientific, trailing zeros kept
///   (`0.0000001` -> `1E-7`, `0.000000100` -> `1.00E-7`, `0.0000000` ->
///   `0E-7`; #3212)
/// - Scientific notation: normalize mantissa (`12e2` -> `1.2E+3`), uppercase E, explicit +
/// - `e0`/`e-0`: eliminate the exponent entirely (`5.5e0` -> `5.5`)
/// - Negative exponents >= -5: convert to decimal (`1e-3` -> `0.001`)
/// - Negative exponents < -5: keep scientific (`1e-10` -> `1E-10`)
/// - Negative zero: preserved as `-0` (`-000` also collapses to `-0`, not
///   `0` -- the sign survives stripping an all-zero digit string, matching
///   real jq's own `-0` preservation, oracle-verified)
///
/// Shared by the CLI's `--jq-compat` output formatter
/// (`src/bin/succinctly/jq_runner.rs`) and every library-level path that
/// renders a `NumberLiteral` (`to_json`, `tostring`, `@json`, string
/// interpolation, error-message previews) -- a single definition so the two
/// cannot drift, per the #106 lesson in `CLAUDE.md`.
///
/// # Design note (#1224)
///
/// This function is deliberately permissive, not precondition-gated:
/// every internal construction site for a `NumberLiteral`
/// (`from_number_bytes`, the jq-filter lexer, JSON's `number_literal()`,
/// YAML's `is_preservable_float_literal`) already only ever produces
/// RFC-8259-canonical number syntax or this crate's one deliberately
/// lenient exception, a leading-dot spelling (`.5`/`-.5`, #1171) -- but
/// `OwnedValue::NumberLiteral`/`Literal::NumberLiteral` are both public
/// enum variants with public fields, so nothing at the *type* level stops
/// an external caller from constructing one with arbitrary text and
/// reaching this function through 100% safe code. Rather than assert that
/// precondition (tried, and reverted: it fired on this module's own
/// existing tests for genuinely malformed input -- invalid UTF-8,
/// unparseable exponents, #1180's own leading-zero-mantissa repros --
/// which this function has always been expected to degrade gracefully on,
/// not reject), every code path here already falls back to a reasonable
/// best-effort result instead of panicking: invalid UTF-8 renders lossily,
/// an unparseable exponent echoes the raw text unchanged, and (since this
/// same fix) an insignificant leading zero/`+` on the plain-integer/
/// decimal paths canonicalizes rather than echoing verbatim. A future
/// caller passing genuinely unexpected text gets a defined, non-panicking
/// answer either way.
pub fn format_number_jq_compat(raw: &[u8]) -> String {
    format_number_jq_compat_at(raw, None)
}

/// `to_json_input_bridge`'s `finite_literal` (#5491): [`format_number_jq_compat`], except a
/// literal that overflows `f64` past decNumber's exponent limit is written as the bridge's
/// infinity token.
///
/// That formatter spells such a literal as `DBL_MAX`'s display text, which is no overflow: the
/// reparse reads it back as an ordinary finite literal that prints `E+308`, where jq prints
/// `e+308`. The token reads back as the bare infinity, which prints as `DBL_MAX` the way jq
/// does for a literal that has no text to keep. The check parses the literal as well as reading
/// the text, so a finite literal cannot be turned into an infinity.
fn input_bridge_literal_text(raw: &[u8]) -> String {
    let text = format_number_jq_compat(raw);
    let negative = text.starts_with('-');
    if text == infinite_float_preview_text(negative)
        && core::str::from_utf8(raw)
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .is_some_and(f64::is_infinite)
    {
        return overflow_literal_text(negative).to_string();
    }
    text
}

/// [`format_number_jq_compat`], appended to `out` (#5594): a literal the formatter would hand
/// back unchanged ([`is_jq_canonical_number`]) is copied as it is, so the printer allocates no
/// `String` per number. It takes the literal as the `str` a `NumberLiteral` already holds, so
/// nothing re-validates its UTF-8.
fn push_number_jq_compat(out: &mut String, literal: &str, _is_float: bool) {
    if is_jq_canonical_number(literal.as_bytes()) {
        out.push_str(literal);
    } else {
        out.push_str(&format_number_jq_compat(literal.as_bytes()));
    }
}

/// [`input_bridge_literal_text`], appended to `out` (#5594). A canonical literal has no exponent,
/// so it is never the overflow the bridge respells, and is copied as [`push_number_jq_compat`]
/// copies it.
fn push_input_bridge_literal_text(out: &mut String, literal: &str, _is_float: bool) {
    if is_jq_canonical_number(literal.as_bytes()) {
        out.push_str(literal);
    } else {
        out.push_str(&input_bridge_literal_text(literal.as_bytes()));
    }
}

/// [`format_number_jq_compat`]'s preview-bounded twin: caps the exponent-
/// notation mantissa at [`PREVIEW_MANTISSA_DIGIT_CAP`] digits, for
/// [`crate::jq::stream::stream_owned_value_json_jq`] alone -- every call
/// site of that function funnels straight into `error.rs`'s
/// `dump_truncated`'s own tiny (14-29 byte) `PreviewSink` budget, so
/// nothing past a handful of leading digits is ever visible regardless.
/// Without this, an adversarial multi-megabyte literal reaching an error
/// message costs seconds to *construct* the full rendering just to discard
/// nearly all of it -- exactly the cost #358/#1253 originally capped this
/// function to avoid, reopened once #3257 made the *real*-output path
/// (this function) unconditionally uncapped to match jq. #1274's
/// plain-notation silent-truncation bug doesn't apply here: a preview
/// showing fewer digits than the true value is expected and harmless (it's
/// about to be cut down further anyway), unlike real output, which must be
/// exact.
pub(crate) fn format_number_for_preview(raw: &[u8]) -> String {
    format_number_jq_compat_at(raw, Some(PREVIEW_MANTISSA_DIGIT_CAP))
}

/// A cap generous enough that it never visibly affects a `dump_truncated`
/// (`error.rs`) preview (whose own budget -- `DUMP_BUDGET_WIDE`, 29 bytes
/// -- is far smaller), but small enough to keep
/// [`format_number_for_preview`]'s construction cost negligible regardless
/// of how large the source literal is.
const PREVIEW_MANTISSA_DIGIT_CAP: usize = 64;

fn format_number_jq_compat_at(raw: &[u8], mantissa_digit_cap: Option<usize>) -> String {
    let s = match core::str::from_utf8(raw) {
        Ok(s) => s,
        Err(_) => return String::from_utf8_lossy(raw).into_owned(),
    };

    // #7469: a parsed infinity's text is decNumber's word, which jq prints as `DBL_MAX`.
    if let Some(sign) = literal_infinity_sign(s) {
        return infinite_float_preview_text(sign < 0).to_string();
    }

    // #2802: a YAML integer written `0x1f` or `0o17` is no JSON number, and the plain-integer
    // path below would read its `0` as an insignificant leading zero (`x1f`). It prints as the
    // number it is.
    if matches!(raw, [b'0', b'x' | b'o', ..]) {
        if let crate::yaml::ResolvedScalar::Int(n) = crate::yaml::resolve_plain(s) {
            return n.to_string();
        }
    }

    // Check if it contains exponent notation
    let has_exp = s.contains('e') || s.contains('E');
    let has_dot = s.contains('.');

    if !has_exp && !has_dot {
        // Plain integer - canonicalize away an insignificant leading
        // zero/`+` (#1224, mirroring #1180's identical fix for the
        // exponent-notation mantissa path -- `split_mantissa`/
        // `normalize_extreme_literal_mantissa` below). Originally
        // reachable only via a directly-constructed `NumberLiteral`
        // bypassing `is_valid_number`'s gate (#1224's own note) -- #1149's
        // leading-zero materialization fix (`from_number_bytes`,
        // `DocumentValue::number_literal`) now makes this a real,
        // exercised path too: both store the *original* un-stripped bytes
        // as the literal spelling (matching the leading-dot case just
        // below) and rely entirely on this canonicalization to fix
        // display, rather than each independently stripping the zero
        // themselves.
        return strip_insignificant_leading_zero_and_plus(s);
    }

    if !has_exp {
        // Plain decimal without exponent - preserve trailing zeros
        // (`0.10` stays `0.10`), but canonicalize an insignificant leading
        // zero/`+` in the integer part the same way (#1224). This also
        // folds in real jq's own reader adding a leading `0` to a
        // leading-dot spelling even under plain identity -- confirmed
        // live: `.500 | .` -> `0.500` (#1171) -- for free: an *absent*
        // integer part strips to the same canonical `0` a `007`-style one
        // does. Also now the real display fix for #1149's leading-zero
        // leniency (`007.500` -> `7.500`), for the same reason as the
        // plain-integer branch above.
        //
        // Unless decNumber's to-scientific-string rule, which jq 1.7.1
        // renders every literal with, picks scientific (#3212): a plain
        // decimal's exponent is minus its fraction digits, so the only
        // question is whether the adjusted exponent falls below -6
        // (`0.0000001` -> `1E-7`, `0.0000000` -> `0E-7`).
        return plain_decimal_scientific(s)
            .unwrap_or_else(|| strip_insignificant_leading_zero_and_plus(s));
    }

    // Has exponent - need to reformat according to jq rules
    // Parse the full number to get the actual value
    let value: f64 = match s.parse() {
        Ok(v) => v,
        Err(_) => return s.to_string(),
    };

    // `has_exp` above guarantees `e`/`E` is present, so the position is
    // always found. The exponent digit string itself is parsed lazily, on
    // demand, by whichever of the branches below actually needs it
    // (`parse_literal_exponent`/`normalize_extreme_literal_mantissa`) --
    // #1264 removed the one call site that used to parse it eagerly here
    // just to fast-path an `exp == 0` literal, since that fast path had its
    // own precision-loss bug and turned out to be exactly equivalent to
    // (not a genuine shortcut ahead of) the shared string-based logic below.
    let exp_pos = s.find(['e', 'E']).expect("has_exp guarantees e/E present");

    // A literal whose magnitude overflows f64 (e.g. `1e400`) parses to
    // +/-infinity, not a parse error - `value` above is non-finite in that
    // case. The normalized-scientific-notation branch below renormalizes via
    // `log10`/`pow` on `value`, which on an infinite input produces garbage
    // (`log10(inf).floor() as i32` saturates to `i32::MAX`, and dividing by
    // `10^i32::MAX` yields `NaN`) rather than erroring - so it must be
    // special-cased here, before that branch ever runs. `tostring` and the
    // text formats reach it with a jq-mode overflowed literal (`1e400` ->
    // `1E+400`, #3212), as does ordinary output.
    if !value.is_finite() {
        return format_overflow_literal_mantissa(
            s,
            exp_pos,
            value.is_sign_negative(),
            mantissa_digit_cap,
        );
    }

    // A zero-valued literal (`0.0e-400` or a genuinely-underflowed nonzero
    // mantissa like `1e-400`) picks its notation on a *different* threshold
    // than every other case below -- both `exp == 0` and the `-5..0` window
    // just below use the literal's own *written* exponent, which #1207
    // found is simply the wrong axis once a written exponent and a fraction
    // are both present (`0.0e-400`'s written exponent is `-400`, but its
    // *shifted* exponent -- what actually determines notation, matching
    // #1178's own shift math -- is `-401`). Intercepting here, before either
    // raw-exponent check, keeps this one shifted-exponent rule as the only
    // path a zero-valued literal can take (`value == 0.0` is true for
    // `-0.0` too, so this also subsumes the old `exp == 0` branch's
    // negative-zero special case below -- that branch's own sign-handling
    // stays necessary for a *nonzero* integer-valued literal like `-5e0`,
    // just no longer for `-0e0` specifically).
    if value == 0.0 {
        return format_near_zero_literal(s, exp_pos, value.is_sign_negative(), mantissa_digit_cap);
    }

    // #1264: `exp == 0` (an explicit `e0`/`e-0`/`E0` spelling) used to have
    // its own fast path here -- an exact `value as i64` cast for a small
    // integer-valued literal, else `format!("{value}")` (plain `f64`
    // `Display`) for everything else. That `Display` fallback silently lost
    // precision beyond `f64`'s own round-trip guarantee (~17 significant
    // digits) for a fractional or `>= 1e15` literal instead of preserving
    // the literal's exact source digits the way every other case in this
    // function does (`-824118596092576.85097746e0` -> `-...576.9`,
    // `99999999999999999e0` -> `100000000000000000`, both wrong -- oracle-
    // confirmed against jq 1.7.1). No special-casing needed at all: with
    // `parsed_exp == 0` folded into `normalize_extreme_literal_mantissa`'s
    // shift math below, `shifted_exp` reduces to exactly `shift` -- *not*
    // always `0` (a multi-digit integer mantissa like `500e0` shifts to a
    // positive `shifted_exp`, correctly routing through the
    // `format_positive_shifted_plain`/#1244 plain-decimal path below rather
    // than `format_shifted_mantissa`'s own `shifted_exp == 0` arm; a
    // magnitude-<1 mantissa past `-6` shifts to scientific instead, e.g.
    // `0.0000005e0` -> `5E-7`, matching real jq -- code review, #1264).
    // Falling straight through to that general logic instead of keeping a
    // dedicated fast path here gives the identical, already-verified-
    // correct answer for every case that used to take the `value as i64`
    // fast path too -- confirmed via a broad randomized differential sweep
    // against jq 1.7.1, not just the cases this comment names.

    // #1226: real jq's bare-integer/decimal-window choice for the *rest* of
    // this function (every nonzero, non-subnormal mantissa the `exp == 0`
    // branch above didn't already claim) is also decided by the mantissa's
    // *shifted* exponent, not its raw written one -- the exact same axis
    // #1207 established for the zero-mantissa case, extended here to
    // nonzero mantissas. `5e-6`'s raw exponent (`-6`) falls outside the old
    // `-5..0` window and used to fall through to scientific notation, but
    // its shift is `0` (a single-digit mantissa), so its *shifted*
    // exponent is also `-6` -- inside real jq's actual `-6..=-1` decimal
    // window (oracle-verified, matching #1207's own zero-mantissa
    // boundary). `50e-1` is the inverse mismatch: raw exponent `-1` (which
    // *was* inside the old window, so it never reached scientific
    // notation) but shift `1` (mantissa `"50"` is two digits), giving
    // shifted exponent `0` -- real jq renders this as `5.0`, keeping the
    // mantissa's own trailing zero, not the bare `5` a *value*-based
    // renderer would produce (`50e-1` and `5e0` parse to the identical
    // `f64`, so only the literal's own text can tell them apart) -- this
    // is why `format_shifted_mantissa` below is string-based, not the
    // value-based rounding-and-trimming the old `(-5..0)` window's
    // `format_decimal_jq` used (removed -- this replaced its one call
    // site).
    //
    // A nonzero `value` (checked above) guarantees at least one
    // significant mantissa digit, so this always succeeds -- the same
    // invariant `format_overflow_literal_mantissa` relies on for its own
    // `unreachable!()`.
    //
    // `new_exp`'s saturation (ignored via `.value()`): `s` already parsed
    // successfully to a finite, nonzero `f64` to reach this path at all
    // (subnormal included, since #1206 folded that case in here too), so
    // its written exponent digit string was in `i128`'s range long before
    // it was in `f64`'s -- unlike `format_near_zero_literal` (#1273), this
    // path can't actually observe a saturated exponent in practice.
    let Ok(NormalizedMantissa {
        mantissa_str,
        new_exp,
        digit_count,
    }) = normalize_extreme_literal_mantissa(s, exp_pos, mantissa_digit_cap)
    else {
        unreachable!("nonzero value implies normalize_extreme_literal_mantissa succeeds")
    };
    let shifted_exp = new_exp.value();
    let sign = if value.is_sign_negative() { "-" } else { "" };
    if shifted_exp == 0 || (-6..=-1).contains(&shifted_exp) {
        // #1274: this window is *unconditionally* a decimal render --
        // `format_shifted_mantissa` never falls back to scientific notation
        // within it -- so it always needs every given digit, which
        // `mantissa_str` already holds (#3257 removed the cap this used to
        // work around).
        return format_shifted_mantissa(sign, &mantissa_str, shifted_exp);
    }

    // #1244: a *positive* shifted exponent doesn't follow a comparably
    // simple window to the negative side above -- real jq keeps plain
    // decimal notation whenever the literal's own given significant digits
    // are enough to cover the value's whole integer part without implying
    // extra unstated trailing zeros (`500000e-1`, shifted exponent 4 but 6
    // given digits, stays plain `50000.0`), and only switches to scientific
    // once the shift would need to fabricate digits past what was given
    // (`99999999999999e1`, shifted exponent 14 but only 14 given digits --
    // one short -- goes scientific `9.9999999999999E+14`). `shifted_exp <
    // digit_count` is exactly that condition (oracle-verified against jq
    // 1.7.1 across a broad randomized/boundary sweep, both signs).
    //
    // #1274/#3257: `digit_count` -- not `shifted_exp` -- is what can be
    // enormous here, and it can be even for a small, ordinary shift: a
    // modest-magnitude literal with an enormous fractional part
    // (`"1".repeat(50) + "." + "9".repeat(150_000) + "e0"`, parses to a
    // perfectly ordinary finite `f64` around `1e49`, well under any overflow
    // concern) still gives real jq's own display the full 150,050 given
    // digits -- `mantissa_str` already holds every one of them (#3257
    // removed the render cap #1274 worked around here).
    if shifted_exp > 0 {
        if let Some(plain) =
            format_positive_shifted_plain(sign, &mantissa_str, shifted_exp, digit_count)
        {
            return plain;
        }
    }

    // For every other case (a shifted exponent outside `-6..=0` that isn't
    // plain-eligible above), use
    // normalized scientific notation -- jq normalizes the mantissa to have
    // exactly one digit before the decimal point, which `mantissa_str`
    // computed above already is.
    //
    // #1206: reuses that same string-based `mantissa_str`/`shifted_exp`
    // rather than re-deriving a mantissa from `value` via
    // `libm::log10`/`libm::pow` arithmetic (removed here, along with its
    // sole caller `format_mantissa_jq`) -- the same string-based source-
    // digit derivation `format_overflow_literal_mantissa` and
    // `format_near_zero_literal` already use for their own scientific
    // output. That f64-based recomputation had two independent,
    // oracle-confirmed bugs across the normal-magnitude domain it covered:
    // it silently trimmed trailing zeros the mantissa's own source
    // spelling had (`1.50e10` -> `1.5E+10` instead of real jq's `1.50E+10`),
    // and its "snap to nearest integer if very close" heuristic could round
    // a mantissa up to exactly `10`, violating the `[1, 10)` single-
    // leading-digit invariant scientific notation requires
    // (`9.9999999999999e-64` -> `10E-64` instead of real jq's
    // `9.9999999999999E-64`) -- both confirmed live against jq 1.7.1.
    //
    // This also makes the standalone `!value.is_normal()` (#1177, subnormal)
    // check this function used to have here dead weight, since removed:
    // `format_near_zero_literal`'s own `Ok` arm (the only arm a nonzero
    // mantissa -- guaranteed by the `value == 0.0` check above -- ever
    // takes) was already exactly `assemble_scientific(sign, mantissa_str,
    // new_exp)` from a *second* `normalize_extreme_literal_mantissa(s,
    // exp_pos)` call on the same `s`/`exp_pos` this function normalizes
    // once, above. That redundancy only existed because the code being
    // replaced here was f64-arithmetic-based and genuinely unsafe on a
    // subnormal `value` (imprecise renormalization, or division by a
    // pow()-underflowed zero -- see git history); now that this path is
    // string-based too, subnormal and normal magnitudes take the identical
    // call with no separate handling needed (code review, #1206).
    assemble_scientific(sign, &mantissa_str, shifted_exp)
}

/// jq mode's bare `Float` display: no forced decimal point.
///
/// Matches real jq's own convention that a computed value (one with no
/// preserved `NumberLiteral` source text) loses its literal formatting
/// entirely (`1.0 + 4.0` prints `5`, not `5.0`). Named and shared, rather
/// than a hand-copied `|f| f.to_string()` closure at each call site, per the
/// #106 "duplicated predicates diverge silently" lesson in `CLAUDE.md` --
/// [`to_json`](OwnedValue::to_json), `to_json_for_reindex_at_depth`'s
/// jq-mode fallback, and [`stream::stream_owned_value_json_jq`](crate::jq::stream)
/// all need this exact formatter.
///
/// #2456: a plain `f.to_string()` alone is wrong past
/// [`jq_float_is_scientific`]'s threshold -- Rust's `Display` for `f64` never
/// switches to exponential notation, so a computed value like `1e100` used to
/// come out as a 101-digit decimal expansion where real jq 1.7.1 prints
/// `1e+100`.
///
/// `f` must be finite, like [`jq_float_is_scientific`] -- NaN/Infinity have
/// no JSON spelling here and must be special-cased by the caller (every
/// current call site already does, via `is_nan()`/`is_infinite()` upstream).
/// Two-digit decimal lookup table for fast stack integer formatting.
const DEC_DIGITS_LUT: &[u8; 200] = b"0001020304050607080910111213141516171819\
2021222324252627282930313233343536373839\
4041424344454647484950515253545556575859\
6061626364656667686970717273747576777879\
8081828384858687888990919293949596979899";

/// Format an unsigned 64-bit integer into `buf` without heap allocation, returning the slice of
/// formatted ASCII decimal bytes.
#[inline]
pub fn format_u64_bytes(mut n: u64, buf: &mut [u8; 20]) -> &[u8] {
    let mut pos = buf.len();
    while n >= 100 {
        let d = ((n % 100) as usize) * 2;
        n /= 100;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[d];
        buf[pos + 1] = DEC_DIGITS_LUT[d + 1];
    }
    if n >= 10 {
        let d = (n as usize) * 2;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[d];
        buf[pos + 1] = DEC_DIGITS_LUT[d + 1];
    } else {
        pos -= 1;
        buf[pos] = b'0' + (n as u8);
    }
    &buf[pos..]
}

/// Format a signed 64-bit integer into `buf` without heap allocation, returning the slice of
/// formatted ASCII decimal bytes.
#[inline]
pub fn format_i64_bytes(n: i64, buf: &mut [u8; 20]) -> &[u8] {
    let neg = n < 0;
    let mut mag = n.unsigned_abs();
    let mut pos = buf.len();
    while mag >= 100 {
        let d = ((mag % 100) as usize) * 2;
        mag /= 100;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[d];
        buf[pos + 1] = DEC_DIGITS_LUT[d + 1];
    }
    if mag >= 10 {
        let d = (mag as usize) * 2;
        pos -= 2;
        buf[pos] = DEC_DIGITS_LUT[d];
        buf[pos + 1] = DEC_DIGITS_LUT[d + 1];
    } else {
        pos -= 1;
        buf[pos] = b'0' + (mag as u8);
    }
    if neg {
        pos -= 1;
        buf[pos] = b'-';
    }
    &buf[pos..]
}

/// Fixed-capacity stack buffer implementing [`core::fmt::Write`] for zero-allocation float formatting.
struct StackFmt<const N: usize> {
    buf: [u8; N],
    len: usize,
}

impl<const N: usize> StackFmt<N> {
    #[inline]
    const fn new() -> Self {
        Self {
            buf: [0; N],
            len: 0,
        }
    }

    #[inline]
    fn push_bytes(&mut self, bytes: &[u8]) {
        self.buf[self.len..self.len + bytes.len()].copy_from_slice(bytes);
        self.len += bytes.len();
    }

    #[inline]
    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).expect("StackFmt only stores ASCII bytes")
    }
}

impl<const N: usize> core::fmt::Write for StackFmt<N> {
    #[inline]
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let bytes = s.as_bytes();
        if self.len + bytes.len() > N {
            return Err(core::fmt::Error);
        }
        self.push_bytes(bytes);
        Ok(())
    }
}

/// Format a finite `f64` as Rust's `{f:e}` onto the stack and split it into
/// `(mantissa_len, exponent)` inside `buf`.
#[inline]
fn format_sci_on_stack(f: f64, buf: &mut StackFmt<40>) -> (usize, i64) {
    use core::fmt::Write as _;
    debug_assert!(
        f.is_finite(),
        "format_sci_on_stack requires a finite value; NaN/Infinity must be special-cased by the caller"
    );
    let _ = write!(buf, "{f:e}");
    let bytes = &buf.buf[..buf.len];
    let mut e_pos = bytes.len();
    while e_pos > 0 {
        e_pos -= 1;
        if bytes[e_pos] == b'e' {
            break;
        }
    }
    let exp_bytes = &bytes[e_pos + 1..];
    let (neg, digits) = if exp_bytes.first() == Some(&b'-') {
        (true, &exp_bytes[1..])
    } else {
        (false, exp_bytes)
    };
    let mut exp = 0i64;
    for &b in digits {
        exp = exp * 10 + i64::from(b - b'0');
    }
    if neg {
        exp = -exp;
    }
    (e_pos, exp)
}

/// Format a finite `f64` into `buf` (at most 48 bytes) using jq's bare-float convention,
/// running `flt2dec` only once and with zero heap allocations.
pub fn format_jq_bare_float_bytes(f: f64, out_buf: &mut [u8; 48]) -> &[u8] {
    // Exact integer fast path: every exact integer in `[-2^53, 2^53]` has at
    // most 16 digits (`decpt <= 16 <= ndigits + 15`), so jq never prints it in
    // scientific notation and it can never sit on a decimal midpoint tie.
    if f.abs() <= 9_007_199_254_740_992.0 {
        let i = f as i64;
        if i as f64 == f {
            if i == 0 && f.is_sign_negative() {
                out_buf[0] = b'-';
                out_buf[1] = b'0';
                return &out_buf[..2];
            }
            let mut int_buf = [0u8; 20];
            let s = format_i64_bytes(i, &mut int_buf);
            let n = s.len();
            out_buf[..n].copy_from_slice(s);
            return &out_buf[..n];
        }
    }

    let mut sci_buf = StackFmt::<40>::new();
    let (mantissa_len, exp) = format_sci_on_stack(f, &mut sci_buf);
    let mantissa = &sci_buf.buf[..mantissa_len];
    let (neg, mag) = if mantissa.first() == Some(&b'-') {
        (true, &mantissa[1..])
    } else {
        (false, mantissa)
    };
    // `mag` is either `"d"` (1 digit) or `"d.ddd..."` (`mag.len() - 1` digits).
    let ndigits = if mag.len() > 2 { mag.len() - 1 } else { 1 };
    let decpt = exp + 1;
    let is_sci = decpt <= -4 || decpt > ndigits as i64 + 15;

    if is_sci {
        if shortest_decimal_is_wrong_tie(f, &sci_buf.as_str()[..mantissa_len], exp) {
            sci_buf.buf[mantissa_len - 1] -= 1;
        }
        let mut len = mantissa_len;
        out_buf[..len].copy_from_slice(&sci_buf.buf[..mantissa_len]);
        out_buf[len] = b'e';
        len += 1;
        out_buf[len] = if exp < 0 { b'-' } else { b'+' };
        len += 1;
        let abs = exp.unsigned_abs();
        if abs < 10 {
            out_buf[len] = b'0';
            out_buf[len + 1] = b'0' + (abs as u8);
            len += 2;
        } else {
            let mut exp_buf = [0u8; 20];
            let exp_bytes = format_u64_bytes(abs, &mut exp_buf);
            out_buf[len..len + exp_bytes.len()].copy_from_slice(exp_bytes);
            len += exp_bytes.len();
        }
        return &out_buf[..len];
    }

    // Non-scientific fixed-point rendering written directly into `out_buf`.
    let mut len = 0usize;
    if neg {
        out_buf[len] = b'-';
        len += 1;
    }
    let first_digit = mag[0];
    let rest_digits = if mag.len() > 2 { &mag[2..] } else { &[] };
    if decpt <= 0 {
        out_buf[len] = b'0';
        out_buf[len + 1] = b'.';
        len += 2;
        let zeros = (-decpt) as usize;
        out_buf[len..len + zeros].fill(b'0');
        len += zeros;
        out_buf[len] = first_digit;
        len += 1;
        out_buf[len..len + rest_digits.len()].copy_from_slice(rest_digits);
        len += rest_digits.len();
    } else {
        let decpt_u = decpt as usize;
        if decpt_u >= ndigits {
            out_buf[len] = first_digit;
            len += 1;
            out_buf[len..len + rest_digits.len()].copy_from_slice(rest_digits);
            len += rest_digits.len();
            let zeros = decpt_u - ndigits;
            out_buf[len..len + zeros].fill(b'0');
            len += zeros;
        } else {
            out_buf[len] = first_digit;
            len += 1;
            let before_dot = decpt_u - 1;
            out_buf[len..len + before_dot].copy_from_slice(&rest_digits[..before_dot]);
            len += before_dot;
            out_buf[len] = b'.';
            len += 1;
            let after_dot = &rest_digits[before_dot..];
            out_buf[len..len + after_dot.len()].copy_from_slice(after_dot);
            len += after_dot.len();
        }
    }
    // SAFETY: `out_buf[..len]` contains only ASCII `-`, `.`, and `0`..=`9`.
    let fixed_str = core::str::from_utf8(&out_buf[..len]).expect("float digits are ASCII");
    if shortest_decimal_is_wrong_tie(f, fixed_str, 0) {
        out_buf[len - 1] -= 1;
    }
    &out_buf[..len]
}

/// Write a finite `f64` using jq's bare-float convention directly into `out` with zero heap
/// allocations.
#[inline]
pub fn write_jq_bare_float<W: core::fmt::Write>(out: &mut W, f: f64) -> core::fmt::Result {
    let mut buf = [0u8; 48];
    let bytes = format_jq_bare_float_bytes(f, &mut buf);
    out.write_str(core::str::from_utf8(bytes).expect("float digits are ASCII"))
}

#[must_use]
pub fn jq_bare_float_display(f: f64) -> String {
    let mut buf = [0u8; 48];
    let bytes = format_jq_bare_float_bytes(f, &mut buf);
    String::from(core::str::from_utf8(bytes).expect("float digits are ASCII"))
}

/// Corrects the rare exact-tie case where Rust's shortest-round-trip `f64`
/// formatter (`f.to_string()`/`Display`/`{f:e}`, which `s` is the digit
/// output of) and a real jq/yq's dtoa (jq: David Gay's C `dtoa`, mode 0; yq:
/// Go's `strconv.FormatFloat`) both produce a *valid* shortest decimal for
/// `f`, but pick different ones -- #2542.
///
/// `s` is plain digits with an optional `.` and optional leading `-` (either
/// `f.to_string()`'s own decimal spelling, or `{f:e}`'s normalized mantissa)
/// representing `s_value * 10^extra_exp10` -- `extra_exp10` is `0` for a
/// plain decimal spelling (`s` already *is* the full value) and the
/// scientific exponent when `s` is a mantissa (its digits alone are only
/// part of the value). Both this crate's jq mode ([`jq_bare_float_display`],
/// both branches) and yq mode ([`crate::yaml::format_float_with_fraction`],
/// [`crate::yaml::format_float_yq_yaml`]'s ordinary closure, and
/// [`crate::yaml::format_float_yq_with`]'s scientific branch, shared by
/// both public yq formatters) share this one function rather than each
/// reimplementing the tie check, since jq's and yq's own dtoa references
/// were independently confirmed (live, `/usr/bin/jq` 1.7.1 and Homebrew
/// `yq` v4.53.3) to break the same tie the same way.
///
/// A tie happens only when `f`'s exact value sits precisely halfway between
/// two adjacent decimals at the minimal round-tripping precision (`s` and
/// `s` with its last digit decremented by one -- always decremented, never
/// incremented, since the last digit of the *lower*-magnitude tie candidate
/// is always the even one in every empirically observed case, and
/// decrementing therefore never needs a decimal literal longer than `s`;
/// see below). Live-verified (against `/usr/bin/jq` 1.7.1, 350 constructed
/// exact-tie doubles spanning the whole non-scientific magnitude range plus
/// the reachable half of the scientific range -- see `extra_exp10` above):
/// Rust's formatter always breaks such a tie by rounding away from zero
/// (picking the higher-magnitude candidate), while jq/yq always break it
/// toward the candidate whose last decimal digit is even (classic
/// round-half-to-even, applied to the *decimal* digit -- not, as might be
/// guessed, to the parity of `f`'s binary significand, which does not
/// predict jq's choice at all: tested and rejected, see issue #2542's
/// investigation notes).
///
/// Because the last digit of `s` is always odd whenever `s` is the
/// away-from-zero side of a real tie, decrementing it by exactly one is
/// always a plain digit substitution with no borrow into earlier digits --
/// so this never needs to re-derive the mantissa or touch anything but the
/// final character. When `s`'s last digit is already even, `s` cannot be
/// the "wrong" side of a tie (see above) and is returned unchanged with no
/// arithmetic at all.
///
/// A tie is only corrected when the lower candidate reads back as `f` (#7730). It does wherever
/// the doubles either side of `f` are equally far away, since the upper one, `s`, does; at a power
/// of two the double below is half as far away, and of every double only `±2^-24` has a tie whose
/// lower candidate (`5.960464477539062e-08`) falls outside that narrower half. jq's dtoa never
/// offers such a candidate, so jq prints `s` there, and so does this.
///
/// The expensive part is confirming a *genuine* tie rather than merely a
/// same-length neighbor that also happens to round-trip: many non-tied
/// doubles have a same-length decimal neighbor that round-trips too (the
/// double's rounding interval is wider than the decimal grid at that
/// precision) while still being strictly farther from `f` than `s` --
/// 19 such cases turned up in a 200-double sample during this issue's
/// investigation, and naively "correcting" on round-trip alone would have
/// replaced `s` with a *wrong*, farther answer in every one of them. The
/// only way to tell the two apart is to check `f` against the exact
/// arithmetic midpoint, not just against round-trip-ability.
///
/// That check is done with exact integer arithmetic, never floating point:
/// writing `|f| = m * 2^e` (`m`: 53-bit significand with its implicit
/// leading bit folded in; `e`: unbiased binary exponent) and
/// `s_value = n / 10^(k - extra_exp10)` (`n`: `s`'s digits read as one
/// integer; `k`: digits after `s`'s own decimal point), the tie condition
/// `|f| == (2n - 1) / (2 * 10^(k - extra_exp10))` rearranges, via
/// [`is_exact_midpoint`], to a pure-integer equation. Every intermediate
/// product uses `checked_*` arithmetic; any overflow (never observed
/// in-domain at any real call site, but not proof it is impossible for
/// every bit pattern) falls back to returning `s` unchanged rather than
/// risking an incorrect correction -- correctness over completeness, since
/// an uncorrected rare tie is a far smaller divergence than a newly *wrong*
/// answer would be.
pub(crate) fn correct_shortest_decimal_tiebreak(f: f64, s: String, extra_exp10: i64) -> String {
    if !shortest_decimal_is_wrong_tie(f, &s, extra_exp10) {
        return s;
    }
    // Genuine tie: `s`'s last (odd) digit decrements by exactly one with no borrow, since an odd
    // digit minus one never underflows a single digit.
    let mut corrected = s.into_bytes();
    if let Some(last) = corrected.last_mut() {
        *last -= 1;
    }
    String::from_utf8(corrected).expect("ASCII digit substitution stays valid UTF-8")
}

/// Whether `s`, the shortest round-tripping decimal of `f`, is the away-from-zero side of an
/// exact tie -- the one case [`correct_shortest_decimal_tiebreak`] rewrites, by decrementing its
/// last digit. Split out so a writer can ask without owning a `String` (#4923): everything this
/// reads is `s`'s digits and `f`'s bits.
#[allow(clippy::many_single_char_names)] // `f`/`s`/`m`/`e`/`n` match `correct_shortest_decimal_tiebreak`'s doc comment's `m * 2^e` notation
pub(crate) fn shortest_decimal_is_wrong_tie(f: f64, s: &str, extra_exp10: i64) -> bool {
    let Some(&last_byte) = s.as_bytes().last() else {
        return false;
    };
    if !last_byte.is_ascii_digit() || (last_byte - b'0').is_multiple_of(2) {
        return false;
    }

    // The sign never affects the tie check below (magnitude-only).
    let (_, magnitude) = strip_leading_sign(s);
    let (int_part, frac_part) = magnitude.split_once('.').unwrap_or((magnitude, ""));
    let q = extra_exp10 - frac_part.len() as i64;
    // Necessary mod-5 filter before parsing digits into `u128`: for `q < 0`,
    // `5^(-q)` must divide `2n - 1`, so `5 | (2n - 1)`, which holds iff
    // `n ≡ 3 (mod 5)`. Combined with `last_byte` being odd above, only `'3'`
    // can ever satisfy this, rejecting 90% of all fractional floats in 1 compare.
    if q < 0 && last_byte != b'3' {
        return false;
    }
    let Some(n) = int_part
        .bytes()
        .chain(frac_part.bytes())
        .try_fold(0u128, |acc, b| {
            acc.checked_mul(10)?.checked_add(u128::from(b - b'0'))
        })
    else {
        return false;
    };

    // Cheap necessary condition for a tie (#4915). The midpoint is `(2n - 1) / 2 * 10^q`; for a
    // negative `q` that is `(2n - 1) / (2^(1-q) * 5^-q)`, and a double is a dyadic rational, so
    // `5^-q` must divide `2n - 1`. One remainder settles it for all but the genuine ties, where
    // the exact check below (a run of `checked_pow`s, about a hundred nanoseconds) would
    // otherwise run on every odd-ended float. A `u64` remainder is several times cheaper than a
    // `u128` one and covers every float's shortest digits; the wide path is for what does not
    // fit. A divisor or product too wide for `u128` is the exact check's own `None`, which
    // returns `s` as well.
    if q < 0 {
        let k = u32::try_from(-q).ok();
        let narrow = match (k, u64::try_from(n)) {
            (Some(k), Ok(n64)) => 5u64
                .checked_pow(k)
                .zip(n64.checked_mul(2))
                .map(|(p5, twice)| (twice - 1) % p5),
            _ => None,
        };
        let remainder = match narrow {
            Some(r) => Some(u128::from(r)),
            None => k
                .and_then(|k| 5u128.checked_pow(k))
                .zip(n.checked_mul(2).and_then(|t| t.checked_sub(1)))
                .map(|(p5, twice_less_one)| twice_less_one % p5),
        };
        if remainder != Some(0) {
            return false;
        }
    }

    // Magnitude bits via a mask (the sign is the top bit of an IEEE-754
    // double) rather than `f.abs().to_bits()`, so this never runs a
    // floating-point op just to discard the sign.
    let bits = f.to_bits() & 0x7FFF_FFFF_FFFF_FFFF;
    let exp_bits = (bits >> 52) & 0x7FF;
    if exp_bits == 0 {
        // Subnormal: never reached by any real caller of this function --
        // every one only ever formats a value already past its own
        // scientific-notation threshold, far above the subnormal range --
        // but excluded explicitly rather than assumed away.
        return false;
    }
    let m = u128::from((bits & 0xF_FFFF_FFFF_FFFF) | (1u64 << 52));
    // `exp_bits` is an 11-bit field (<= 0x7FF), always representable as `i64`.
    let e = i64::try_from(exp_bits).expect("11-bit exponent field always fits i64") - 1023 - 52;

    if is_exact_midpoint(m, e, q, n) != Some(true) {
        return false;
    }
    // #7730: the lower candidate is only jq's answer when it reads back as `f`. Both candidates
    // are `10^q / 2` from `f` and `s` round-trips, so they do alike wherever the doubles either
    // side of `f` are equally far away; at a power of two (`m == 2^52`, any exponent but the
    // smallest normal one, whose neighbour below is the subnormal one ulp away) the one below is
    // half as far, and `2^-24`'s `...062e-08` reads back as it. dtoa never offers such a digit.
    m != 1 << 52 || exp_bits == 1 || lower_tie_candidate_round_trips(e, q) == Some(true)
}

/// Whether `(n - 1) * 10^q`, the lower candidate of an exact tie at `2^52 * 2^e` (a power of two),
/// reads back as that double (#7730): the double below is `2^(e - 1)` away, so the candidate,
/// `10^q / 2` below, rounds back up when `10^q / 2 <= 2^(e - 2)`, that is `2^q * 5^q <= 2^(e - 1)`.
/// Equality rounds to the even significand, `2^52`'s. `None` (a power too wide for `u128`) is
/// read as `false` by the caller, which then keeps the upper candidate: that one always
/// round-trips, so declining never prints a wrong double.
fn lower_tie_candidate_round_trips(e: i64, q: i64) -> Option<bool> {
    let (twos, fives) = (q - (e - 1), q);
    let pow = |base: u128, exp: i64| base.checked_pow(u32::try_from(exp.max(0)).ok()?);
    let lhs = pow(2, twos)?.checked_mul(pow(5, fives)?)?;
    let rhs = pow(2, -twos)?.checked_mul(pow(5, -fives)?)?;
    Some(lhs <= rhs)
}

/// Exactly (never approximately) decides whether `m * 2^e == (2n - 1) / 2 * 10^q`
/// -- i.e. whether the double `m * 2^e` sits precisely at the arithmetic
/// midpoint between the two decimals `n * 10^q` and `(n - 1) * 10^q`. `None`
/// means the comparison couldn't be carried out exactly (an intermediate
/// product didn't fit `u128`) rather than "false" -- see
/// [`correct_shortest_decimal_tiebreak`]'s caller, which treats that the
/// same as "not a tie" (leaves the input unchanged) precisely because it
/// must never *guess* a tie into existence.
///
/// Multiplying both sides by `2 * 10^-q` clears every denominator and turns
/// the comparison into one pure-integer equation,
/// `m * 2^exp2 * 5^exp5 == (2n - 1) * 2^-exp2 * 5^-exp5`-shaped, where
/// `exp2 = e + 1 - q` and `exp5 = -q` -- `10^x` splits into `2^x * 5^x` for
/// any sign of `x`, and whichever side a given factor's exponent is
/// negative on on, that factor instead multiplies the *other* side (as
/// `2^-exp2`/`5^-exp5`) so every operation stays pure multiplication -- no
/// division, so no rounding is ever introduced by this check itself.
#[allow(clippy::many_single_char_names)] // `m`/`e`/`n` match this function's own doc comment's `m * 2^e` notation; `q` is `correct_shortest_decimal_tiebreak`'s own `extra_exp10 - k`
fn is_exact_midpoint(m: u128, e: i64, q: i64, n: u128) -> Option<bool> {
    let exp2 = e + 1 - q;
    let exp5 = -q;
    let rhs_base = n.checked_mul(2)?.checked_sub(1)?; // 2n - 1

    let pow_checked =
        |base: u128, exp: i64| -> Option<u128> { base.checked_pow(u32::try_from(exp).ok()?) };
    let lhs = m
        .checked_mul(pow_checked(2, exp2.max(0))?)?
        .checked_mul(pow_checked(5, exp5.max(0))?)?;
    let rhs = rhs_base
        .checked_mul(pow_checked(2, (-exp2).max(0))?)?
        .checked_mul(pow_checked(5, (-exp5).max(0))?)?;
    Some(lhs == rhs)
}

#[must_use]
pub fn jq_float_is_scientific(f: f64) -> bool {
    let mut sci_buf = StackFmt::<40>::new();
    let (mantissa_len, exp) = format_sci_on_stack(f, &mut sci_buf);
    jq_float_is_scientific_from_digits(&sci_buf.as_str()[..mantissa_len], exp)
}

/// The threshold decision itself, taking [`jq_float_digits`]'s own output
/// directly -- split out so [`jq_bare_float_display`] can reuse one parse of
/// `f` for both the decision and the render, while [`jq_float_is_scientific`]
/// stays available as a standalone predicate for anything that only needs
/// the bool.
fn jq_float_is_scientific_from_digits(mantissa: &str, exp: i64) -> bool {
    let ndigits = mantissa.bytes().filter(u8::is_ascii_digit).count() as i64;
    let decpt = exp + 1;
    decpt <= -4 || decpt > ndigits + 15
}

/// Join a sign, an already-normalized mantissa, and an exponent into jq's
/// scientific-notation text (`{sign}{mantissa}E{+/-}{exp}`) -- the shared
/// final step of both the finite path above and the overflow path below.
/// `exp.unsigned_abs()`, not `exp` directly via `i128::Display`'s own
/// embedded `-` (#1304 code review): the sign is spelled out here so `+`
/// is explicit too, and `unsigned_abs()`, not `.abs()`, is what stays
/// correct at `exp == i128::MIN` (the saturation sentinel this module's own
/// `checked_add`/`checked_sub` overflow fallbacks can produce), where
/// `.abs()` would itself overflow `i128` but `u128` still holds the
/// magnitude exactly.
fn assemble_scientific(sign: &str, mantissa_str: &str, exp: i128) -> String {
    let exp_sign = if exp < 0 { "-" } else { "+" };
    format!("{sign}{mantissa_str}E{exp_sign}{}", exp.unsigned_abs())
}

/// Parse a literal's exponent digit string at wide (`i128`) precision,
/// saturating to `i128::MIN`/`MAX` by sign on overflow rather than erroring
/// -- the exponent digit string can itself be longer than even `i128` can
/// hold (e.g. `1e999999999999999999999999999999999999999`), and any such
/// value is already certain to be past whichever ceiling (or lack thereof)
/// the caller applies. `i128`, not `i64` (#1270): the near-zero/underflow
/// path (`format_near_zero_literal`) has no deliberate ceiling of its own
/// (only jq's decNumber floor, [`LITERAL_ETINY`], #5508), so an `i64`-width
/// saturation point was reachable by an ordinary (if pathological) document exponent --
/// `1e-999999999999999999999999` (24 nines) saturated to exactly
/// `i64::MIN`. `i128`'s far larger range (~38 digits) pushes that same
/// saturation point out by roughly 19 more orders of magnitude, past what
/// any realistic or plausibly-fuzzed literal would reach, without the
/// complexity of true arbitrary precision -- but a saturation point,
/// wherever it sits, is still reachable by a long enough digit string
/// (#1273), which is why the second element of the returned tuple exists:
/// callers with their own ceiling far below `i128`'s range (`format_overflow_literal_mantissa`'s
/// `>= 1_000_000_000` check, or the ordinary path's implicit bound via
/// `f64::parse` already having succeeded) can ignore it and use the
/// sentinel as "definitely past the ceiling"; [`format_near_zero_literal`]
/// reads it as "past the floor, by its sign", so the sentinel is never
/// displayed as if it were the literal's real exponent (#1273, #5508).
/// Shared so `format_number_jq_compat`'s own exponent dispatch and
/// [`normalize_extreme_literal_mantissa`]'s shift math can't independently
/// drift on how an out-of-range exponent is handled (#1099 code review:
/// an earlier `i32`-width, `.unwrap_or(0)` version of this parse at the
/// `format_number_jq_compat` call site silently treated an out-of-range
/// exponent as exactly `0`, misrouting extreme-underflow literals into the
/// "eliminate exponent" fast path before ever reaching this module).
fn parse_literal_exponent(exp_text: &str) -> ExpParse {
    match exp_text.parse() {
        Ok(v) => ExpParse::Exact(v),
        Err(_) => {
            let (negative, _) = strip_leading_sign(exp_text);
            let sentinel = if negative { i128::MIN } else { i128::MAX };
            ExpParse::Saturated(sentinel)
        }
    }
}

/// Peel a single leading `+`/`-` off `s`, returning whether it was
/// negative and the sign-stripped remainder -- the lexer guarantees at
/// most one leading sign character on any digit text this module works
/// with, so a leading `+`/`-` are mutually exclusive and this only ever
/// checks the first character once.
///
/// Shared so "peel a leading sign off digit text" has exactly one
/// implementation instead of four independently reimplementing it
/// slightly differently (#106, #1304 code review):
/// [`strip_insignificant_leading_zero_and_plus`]'s old
/// `strip_prefix('-')`/`strip_prefix('+')` match, [`split_mantissa`]'s old
/// `strip_prefix(['-', '+'])`, [`parse_literal_exponent`]'s old
/// `trim_start_matches('+')` + `starts_with('-')`, and the since-removed
/// raw-exponent echo's `strip_prefix('+')` then `strip_prefix('-')` were
/// each correct today only because the
/// lexer's own invariant happens to make all four equivalent -- nothing
/// enforced that they'd stay in agreement if it ever didn't. (An initial
/// pass at this consolidation missed the first of these four -- code
/// review caught that the "three" this comment originally claimed left
/// one copy standing in the very file being cleaned up.)
fn strip_leading_sign(s: &str) -> (bool, &str) {
    match s.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, s.strip_prefix('+').unwrap_or(s)),
    }
}

/// An `i128` exponent value together with whether it's the digit string's
/// *exact* parse or a fixed sentinel standing in for a digit string too
/// long for `i128` to hold at all (#1273) -- every caller of
/// [`parse_literal_exponent`] and every field of
/// [`NormalizedMantissa`] that carries an exponent uses this instead of a
/// bare `i128` alongside a separately-tracked `bool`.
///
/// #1304 code review: the two were previously a `(i128, bool)` tuple, and
/// the call site that needs to tell them apart matched the trailing `bool`
/// positionally --
/// `Ok((mantissa_str, _, _, true))` vs `Ok((.., false))` -- so a future
/// edit that swapped which arm got `true`/`false` would compile cleanly
/// and silently invert exact/saturated handling. Matching
/// `ExpParse::Saturated(_)`/`ExpParse::Exact(new_exp)` by name instead
/// makes that swap a compile error (unknown/mismatched variant) rather
/// than a silent behavior inversion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpParse {
    Exact(i128),
    Saturated(i128),
}

impl ExpParse {
    /// The numeric payload either way -- for a call site (`checked_add`/
    /// `checked_sub` against a further shift, or a ceiling comparison like
    /// `format_overflow_literal_mantissa`'s) that treats an exact and a
    /// saturated value identically, since either way the value is already
    /// past whatever ceiling the caller cares about.
    fn value(self) -> i128 {
        match self {
            Self::Exact(v) | Self::Saturated(v) => v,
        }
    }

    fn is_saturated(self) -> bool {
        matches!(self, Self::Saturated(_))
    }
}

/// Split a literal's mantissa text (`s[..exp_pos]`, sign stripped) into its
/// integer and fractional parts -- the sole implementation
/// [`normalize_extreme_literal_mantissa`] builds on, so "how do we split the
/// mantissa out of `s`" has exactly one implementation rather than one
/// hand-copied at each of its own call sites (#106).
fn split_mantissa(s: &str, exp_pos: usize) -> (&str, &str) {
    let raw = &s[..exp_pos];
    // Strip either sign via `strip_leading_sign` (#1304): `+` is as
    // insignificant to the mantissa's own magnitude as `-` already was
    // here, and (unlike `-`) wasn't stripped at all before #1180 -- a
    // leading `+` in `int_part` was misread as its significant leading
    // digit.
    let (_, mantissa) = strip_leading_sign(raw);
    mantissa.split_once('.').unwrap_or((mantissa, ""))
}

// #3257: `normalize_extreme_literal_mantissa`'s scientific-notation mantissa
// used to be capped at 100,000 significant digits (`MAX_RENDERED_MANTISSA_
// DIGITS`, since removed) -- real jq has no such cap (oracle-verified past
// 500,000 digits, no ceiling found), so a longer literal rendered silently
// truncated. Every caller now gets every given digit unconditionally,
// matching jq's own cost profile too: the input already had to contain
// that many bytes to trigger the cost, so it's linear in the attacker's
// own paid-for input, not an amplification -- the same reasoning #1274
// already established for the plain-decimal callers that never had a cap
// to begin with.
//
// This is safe for `dump_truncated`'s own preview-cost independence (the
// original reason a cap existed here at all, #1253): that function bounds
// its own output via an independent streaming `PreviewSink` that stops the
// writer once its own budget is exceeded, not via this module's mantissa
// rendering -- see `dump_truncated_bounds_an_overflowed_literal_with_a_
// huge_mantissa` (`src/jq/error.rs`), which already pinned that bound
// working correctly against a huge mantissa before this cap was removed.

/// Shift a literal's own mantissa digits (the text before `exp_pos`, i.e.
/// before `e`/`E`) into jq's one-digit-before-the-point normalized form,
/// and fold that shift into the literal's own written exponent -- returns
/// `Ok` with a [`NormalizedMantissa`], or `Err(frac_len)` if the mantissa is
/// genuinely all-zero (`0.0e400`, `0.00e-400`), which has no magnitude to
/// normalize against (`frac_len` is the fractional-digit count the `Err`
/// caller needs for its own shift math, #1207 -- surfaced here rather than
/// re-derived by every `Err` caller via a second `split_mantissa` call).
/// `new_exp`'s [`ExpParse::Saturated`] case is [`parse_literal_exponent`]'s
/// own saturation folded through unconditionally (#1273) -- only
/// [`format_near_zero_literal`] actually inspects it (its other two callers
/// both have a ceiling `new_exp`'s value clears regardless of whether it's
/// exact or a saturation sentinel, via [`ExpParse::value`]).
/// Entirely via string manipulation on `s` rather than `log10`/`pow` on the
/// parsed value, since the caller only reaches here when the parsed value
/// has already lost the precision this exists to recover (`+/-infinity` on
/// overflow, exactly `0.0` on underflow/genuine zero).
///
/// Shared by [`format_overflow_literal_mantissa`] and
/// [`format_near_zero_literal`] (#1099) -- the shift math is identical
/// whether the literal's written exponent is enormous-positive (overflow)
/// or enormous-negative (underflow/zero); only what each caller does with
/// `new_exp` afterward differs (overflow caps to infinity text past a
/// ceiling; the near-zero case has no such ceiling, and additionally uses
/// `Err`'s `frac_len` for its own small-magnitude notation choice, #1207).
/// The all-zero-mantissa detection is centralized here rather than
/// pre-checked separately by each caller, so "is this mantissa all-zero"
/// has exactly one implementation instead of two that must be kept in sync
/// by convention (#106).
///
/// Copies up to `mantissa_digit_cap` digits of `rest` into the returned
/// `mantissa_str` (`None` copies every one, unconditionally -- #3257
/// removed the *default* cap this used to take unconditionally, since real
/// jq itself has none here either: #1274 oracle-verified the plain-decimal
/// path past 500,000 digits, and this PR (#3257/#3281) independently
/// verified the *scientific*-notation path too -- live against pinned jq
/// 1.7.1, a 550,000-digit mantissa in scientific-eligible position
/// round-trips through `tostring` at full precision, no ceiling found.
/// `Some` is now used only by [`format_number_for_preview`]'s own tiny,
/// fixed [`PREVIEW_MANTISSA_DIGIT_CAP`], to keep an error-message
/// preview's *construction* cost bounded regardless of the source
/// literal's size). Never affects `new_exp`/`digit_count`, both derived
/// from `shift`/`int_part.len()`/`frac_part.len()` directly, not from what
/// got copied.
fn normalize_extreme_literal_mantissa(
    s: &str,
    exp_pos: usize,
    mantissa_digit_cap: Option<usize>,
) -> Result<NormalizedMantissa, i128> {
    let (int_part, frac_part) = split_mantissa(s, exp_pos);

    // Insignificant leading zeros (`007`) don't change which digit is the
    // mantissa's significant leading one, or the magnitude class it falls
    // into (#1180) -- strip them before classifying `int_part` at all. A
    // leading-dot literal (`.5e400`) already has an empty `int_part`, and an
    // int_part of nothing-but-zeros (`0`, `000`) trims to empty the same
    // way -- both fall into the magnitude-< 1 branch below.
    let int_part = int_part.trim_start_matches('0');

    let (shift, leading, rest, digit_count): (i128, &str, String, i128) = if int_part.is_empty() {
        // Shift right to the first nonzero fractional digit. Genuinely
        // all-zero mantissa (`0.0e400`/`0.0e-400`) has no nonzero digit to
        // shift to -- return `Err(frac_len)` instead, `frac_part.len()` is
        // exactly what the `Err` caller's own shift math needs (#1207).
        let Some(k) = frac_part.find(|c: char| c != '0') else {
            // A bare `as` cast, not `try_from`/`unwrap_or` (#1270 review):
            // `frac_part.len()` is a `usize`, and no realistic (or
            // foreseeable) target has a `usize` wider than `i128` --
            // unlike the *signed*, genuinely document-controlled-and-
            // unbounded exponent digit string `parse_literal_exponent`
            // below saturates against, this widening can't lose precision,
            // so the extra `try_from`/`unwrap_or(i128::MAX)` fallback was
            // dead code carried over from this function's pre-#1270 `i64`
            // width (where a `usize` truly could exceed the target range).
            return Err(frac_part.len() as i128);
        };
        let after = &frac_part[k + 1..];
        let digit_count = (after.len() + 1) as i128;
        let rest = match mantissa_digit_cap {
            Some(cap) => after[..after.len().min(cap)].to_string(),
            None => after.to_string(),
        };
        (-(k as i128 + 1), &frac_part[k..=k], rest, digit_count)
    } else {
        // Mantissa >= 1: shift left past every extra significant
        // integer-part digit. `int_part[1..]` is a slice (no copy); only
        // what actually gets concatenated into `rest` is capped (when
        // `mantissa_digit_cap` is `Some` at all).
        let after_leading = &int_part[1..];
        let digit_count = (int_part.len() + frac_part.len()) as i128;
        let rest = match mantissa_digit_cap {
            Some(cap) if after_leading.len() >= cap => after_leading[..cap].to_string(),
            Some(cap) => {
                let budget = cap - after_leading.len();
                format!(
                    "{after_leading}{}",
                    &frac_part[..frac_part.len().min(budget)]
                )
            }
            None => format!("{after_leading}{frac_part}"),
        };
        (
            int_part.len() as i128 - 1,
            &int_part[..1],
            rest,
            digit_count,
        )
    };

    let parsed_exp = parse_literal_exponent(&s[exp_pos + 1..]);
    // `checked_add`, not `saturating_add` (#1273 review): a `parsed_exp`
    // that's exact on its own (in range, `ExpParse::Exact`) can still
    // overflow once `shift` is folded in, if it lands within `shift` of
    // `i128::MIN`/`MAX` -- `shift` is unbounded (the mantissa's own
    // leading-zero-fraction-digit count, `k` above, was never capped, even
    // before #3257 removed the separate cap on what got copied into
    // `rest`), so this is reachable with an ordinary ~39-digit exponent,
    // not just an already-overlong one. Live-verified: before
    // this check, `0.005e-170141183460469231731687303715884105727`
    // (exponent = i128::MIN+1, a fully in-range parse; mantissa `0.005`
    // gives `shift = -2`) rendered `5E-170141183460469231731687303715884105728`
    // -- the same fabricated sentinel a bare `ExpParse::Saturated` check
    // alone was meant to catch, leaking through a second, uncaught
    // saturation point.
    let (new_exp_value, shift_saturated) = match parsed_exp.value().checked_add(shift) {
        Some(v) => (v, false),
        None => (if shift < 0 { i128::MIN } else { i128::MAX }, true),
    };
    let new_exp = if parsed_exp.is_saturated() || shift_saturated {
        ExpParse::Saturated(new_exp_value)
    } else {
        ExpParse::Exact(new_exp_value)
    };

    let mantissa_str = if rest.is_empty() {
        leading.to_string()
    } else {
        format!("{leading}.{rest}")
    };
    Ok(NormalizedMantissa {
        mantissa_str,
        new_exp,
        digit_count,
    })
}

/// [`normalize_extreme_literal_mantissa`]'s successful result: a literal's
/// mantissa renormalized to jq's one-digit-before-the-point form, together
/// with the exponent that shift folds into and the mantissa's own true
/// (never-truncated) significant-digit count.
///
/// A named struct rather than the `(String, i128, i128, bool)` positional
/// tuple this replaced (#1304 code review) -- see [`ExpParse`]'s own doc
/// comment for the specific risk this and `parse_literal_exponent`'s return
/// type both close off.
struct NormalizedMantissa {
    mantissa_str: String,
    new_exp: ExpParse,
    /// The mantissa's significant-digit count, needed by
    /// `format_number_jq_compat`'s own plain-vs-scientific notation choice
    /// for a positive shifted exponent (#1244); it costs nothing extra to
    /// compute (`str::len()` is O(1)), so it's returned unconditionally
    /// rather than only on request.
    digit_count: i128,
}

/// Renormalize an overflowed literal's own mantissa digits into jq's
/// one-digit-before-the-point scientific form -- see
/// [`normalize_extreme_literal_mantissa`] for the shared shift math. `s` is
/// the full literal text and `exp_pos` the byte index of its `e`/`E`;
/// `negative` is `value.is_sign_negative()` from the caller, which (unlike
/// re-deriving a sign from `s` itself) is correct for `-0.0`-style edge
/// cases too and matches this module's usual `if value < 0.0` idiom.
///
/// Oracle-verified against real jq (issue #930): `1e400` -> `1E+400`,
/// `123e400` -> `1.23E+402`, `12.34e400` -> `1.234E+401`, `0.5e400` ->
/// `5E+399`, `100e400` -> `1.00E+402` (trailing zeros preserved, matching
/// this module's general trailing-zero rule), and beyond jq's own
/// literal-preservation ceiling, DBL_MAX text (`1e1000000000` ->
/// `1.7976931348623157e+308`, matching a computed infinity).
fn format_overflow_literal_mantissa(
    s: &str,
    exp_pos: usize,
    negative: bool,
    mantissa_digit_cap: Option<usize>,
) -> String {
    let sign = if negative { "-" } else { "" };
    // A mantissa of exactly `0` times any exponent is still exactly `0.0`,
    // never `+/-infinity` -- callers only reach this function when `value`
    // has already overflowed, which guarantees a nonzero mantissa.
    //
    // `new_exp`'s saturation (ignored via `.value()`): this function's own
    // ceiling check just below fires regardless of whether `new_exp` is
    // exact or a saturation sentinel -- either way it's past
    // `1_000_000_000` -- so unlike `format_near_zero_literal` (#1273),
    // there is no case here where the distinction changes what gets
    // rendered.
    let Ok(NormalizedMantissa {
        mantissa_str,
        new_exp,
        digit_count,
    }) = normalize_extreme_literal_mantissa(s, exp_pos, mantissa_digit_cap)
    else {
        unreachable!("overflow implies a nonzero mantissa")
    };
    let new_exp = new_exp.value();

    // jq's own literal-preserving text (as opposed to a computed value's
    // DBL_MAX text) only goes up to this exponent magnitude (decNumber's
    // limit) -- oracle-verified: `1e999999999` keeps `1E+999999999`,
    // `1e1000000000` switches to DBL_MAX text instead.
    if new_exp.unsigned_abs() >= 1_000_000_000 {
        return infinite_float_preview_text(negative).to_string();
    }

    // #1244's plain-vs-scientific digit-count rule (see
    // `format_number_jq_compat`'s own use of it) applies here too, not just
    // to the non-overflow path -- an overflowed *value* (this function's
    // whole reason for existing) doesn't mean the *literal* lacks enough
    // given digits to stay plain: `"9".repeat(400) + "e0"` overflows `f64`
    // (400 nines vastly exceeds `f64::MAX`), yet real jq still renders it
    // as a plain 400-digit integer, not scientific notation, because all
    // 400 significant digits were given (`shifted_exp` 399 `<` `digit_count`
    // 400) -- oracle-verified, code review on #1253.
    //
    // #1244/#3257: `mantissa_str` holds every given digit unless a caller
    // opted into `mantissa_digit_cap` (only `format_number_for_preview`
    // does, PR #3281 review) -- a truncated plain render is fine there (about to be
    // cut down further by a preview budget regardless), but would silently
    // reintroduce #1274's real-output bug if a future real-output caller
    // ever passed `Some` here. No `new_exp > 0` guard needed (unlike
    // `format_number_jq_compat`'s own call site, which also sees
    // small/negative shifted exponents): overflow requires `|value| >
    // f64::MAX` (~1.8e308), so `new_exp` is always well past `300` by the
    // time this function is ever reached -- `format_positive_shifted_plain`'s
    // own `debug_assert!` on a positive shift is what would catch a
    // violation of that invariant, not a redundant check here.
    if let Some(plain) = format_positive_shifted_plain(sign, &mantissa_str, new_exp, digit_count) {
        return plain;
    }

    assemble_scientific(sign, &mantissa_str, new_exp)
}

/// Format a literal whose parsed `f64` `value` has lost precision to (or
/// started at) zero -- either genuinely equal to `0.0` (`-0.0` included), or
/// nonzero but *subnormal* (#1099/#1177). `format_number_jq_compat` routes
/// both callers here: `value == 0.0` before any of its other notation
/// checks run (#1207 found this picks notation on a different axis than
/// every other literal, see that call site's own comment), and
/// `!value.is_normal()` afterward for the subnormal case (symmetric with
/// [`format_overflow_literal_mantissa`] on the overflow side).
///
/// [`normalize_extreme_literal_mantissa`] itself distinguishes the two ways
/// a literal reaches this function:
///
/// - A genuinely all-zero mantissa (`0.0e-400`, `Err(frac_len)` here) has no
///   nonzero digit to renormalize around at all -- real jq still shifts the
///   printed exponent by the fractional-zero-digit count the same way it
///   does for a nonzero mantissa (#1178: `0.000e-400` -> `0E-403`, not
///   `0E-400`; a no-fraction spelling like `0e-400` has shift `0` and needs
///   none). That *shifted* exponent, not the literal's raw written one, is
///   what actually determines notation (#1207, oracle-verified for shifted
///   exponents `-8..=2`): `0` picks a bare integer (`0e1` shifts to `0`,
///   prints `0`); `-6..=-1` picks an expanded decimal with `-shifted` zeros
///   after the point (`0e-1` -> `0.0`, ..., `0e-6` -> `0.000000`); anything
///   else keeps the scientific form this function used unconditionally
///   before #1207 (`0e-7` -> `0E-7`, `0e2` -> `0E+2`). Only reachable from
///   the `value == 0.0` caller -- a subnormal `value` can only come from a
///   nonzero mantissa in the first place, so the `!value.is_normal()`
///   caller always takes the `Ok` arm below instead.
/// - A nonzero mantissa that simply underflowed `f64` during parsing
///   (`1e-400`, far below `f64::MIN_POSITIVE`) can't be told apart from the
///   above by the parsed value alone (#1099) -- but real jq's small-window
///   decimal/bare notation never applies to it regardless of its shifted
///   exponent's own magnitude (a mantissa with real precision to preserve
///   always stays scientific); only `assemble_scientific` on the `Ok` arm's
///   own shift math is needed, unaffected by #1207. Oracle-verified against
///   real jq: `1e-400` -> `1E-400`, `12.34e-400` -> `1.234E-399`, `0.5e-400`
///   -> `5E-401`, `100.5e-400` -> `1.005E-398`. Unlike overflow, this side
///   has no *deliberate* ceiling -- `1e-1000000000` (exponent magnitude *at*
///   the overflow ceiling) still prints `1E-1000000000` unchanged, not a
///   fallback to plain `0`. It does have jq's own floor, though (#5508):
///   decNumber rounds a coefficient whose last digit sits below
///   [`LITERAL_ETINY`] (`-1147483646`) to that exponent, half-up on the
///   first dropped digit, so `1e-1147483647` prints `0E-1147483646`,
///   `5e-1147483647` prints `1E-1147483646` and `12.5e-1147483646` prints
///   `1.3E-1147483645` -- see [`round_to_literal_etiny`]. A zero
///   mantissa's exponent is clamped to the same floor and to
///   [`LITERAL_EMAX`] above (`0e9999999999` -> `0E+999999999`), which is
///   also what an exponent too long for `i128` collapses to, by its sign.
///   The floor was once left unmatched on the belief that jq's behaviour
///   there was a bug; it is jq's output, and ADR-0018 matches it.
///
/// `value == 0.0` is true for `-0.0` too (IEEE 754), so `negative` (from the
/// caller's `value.is_sign_negative()`) still needs applying in every arm --
/// real jq keeps the sign throughout, since `log10(0)` is undefined
/// (`-0e5` -> `-0E+5`, `-0e0` -> `-0`, `-0.0e-1` -> `-0.00`).
///
/// **#3257:** every arm below feeds its mantissa to
/// `assemble_scientific`, and
/// `mantissa_str` holds every given digit unless the caller opted into
/// `mantissa_digit_cap` (only `format_number_for_preview` does, PR #3281
/// review) -- fine here, since this function has no plain-decimal branch
/// to silently under-render the way #1274 originally found elsewhere.
fn format_near_zero_literal(
    s: &str,
    exp_pos: usize,
    negative: bool,
    mantissa_digit_cap: Option<usize>,
) -> String {
    let sign = if negative { "-" } else { "" };
    match normalize_extreme_literal_mantissa(s, exp_pos, mantissa_digit_cap) {
        Ok(NormalizedMantissa {
            mantissa_str,
            new_exp,
            ..
        }) => round_to_literal_etiny(sign, &mantissa_str, new_exp),
        Err(frac_len) => {
            // `saturating_sub`, not `checked_sub`: the result is clamped to
            // `LITERAL_ETINY..=LITERAL_EMAX` below, so a `parsed_exp` at or
            // past the `i128` sentinel (`ExpParse::Saturated`) lands on the
            // same bound by its sign, which is the exponent jq prints for it
            // (#5508) -- unlike the old raw-text echo, which `jq` never did.
            let shifted_exp = parse_literal_exponent(&s[exp_pos + 1..])
                .value()
                .saturating_sub(frac_len)
                .clamp(LITERAL_ETINY, LITERAL_EMAX);
            match shifted_exp {
                0 => format!("{sign}0"),
                -6..0 => format!("{sign}0.{}", "0".repeat((-shifted_exp) as usize)),
                _ => assemble_scientific(sign, "0", shifted_exp),
            }
        }
    }
}

/// decNumber's `Etiny` in the context jq 1.7.1 parses a literal with: the
/// exponent of the last digit of the smallest value it keeps. Oracle-
/// captured, not derived (#5508): a coefficient whose last digit sits below
/// it is rounded to it, and a zero's exponent is raised to it.
const LITERAL_ETINY: i128 = -1_147_483_646;

/// decNumber's `Emax` in the same context: the exponent a zero literal's
/// written exponent is clamped to (`0e9999999999` -> `0E+999999999`).
const LITERAL_EMAX: i128 = 999_999_999;

/// Render a nonzero literal that underflowed `f64` the way jq's decNumber
/// does below `Etiny` (#5508): digits whose exponent is under
/// [`LITERAL_ETINY`] are dropped, rounding half-up on the first dropped
/// digit only (`4.99999e-1147483647` -> `0E-1147483646`, `5e-1147483647` ->
/// `1E-1147483646`), the carry can lengthen the coefficient
/// (`99.5e-1147483647` -> `1.0E-1147483645`), and a coefficient that rounds
/// to zero prints as `0E-1147483646`. Anything at or above the floor keeps
/// every given digit.
///
/// `mantissa_str` is `"d"` or `"d.ddd"` and `new_exp` is the exponent of its
/// leading digit. A preview-capped mantissa (`format_number_for_preview`)
/// may hold fewer digits than the literal wrote; rounding is skipped when
/// the first dropped digit is not among them, since its value is unknown.
fn round_to_literal_etiny(sign: &str, mantissa_str: &str, new_exp: ExpParse) -> String {
    // A saturated exponent is below the floor by any digit count (or, for the
    // positive sentinel, unreachable: a nonzero mantissa that large overflows
    // to infinity and takes `format_overflow_literal_mantissa` instead).
    let leading_exp = new_exp.value().min(LITERAL_EMAX);
    let digits: String = mantissa_str.chars().filter(|c| *c != '.').collect();
    // How many leading digits have an exponent at or above the floor.
    let keep = leading_exp - LITERAL_ETINY + 1;
    if keep >= digits.len() as i128 {
        return assemble_scientific(sign, mantissa_str, leading_exp);
    }
    if keep < 0 {
        return assemble_scientific(sign, "0", LITERAL_ETINY);
    }
    let keep = keep as usize;
    let round_up = digits.as_bytes()[keep] >= b'5';
    let mut coefficient: Vec<u8> = digits.as_bytes()[..keep].to_vec();
    if round_up {
        let mut i = coefficient.len();
        loop {
            if i == 0 {
                coefficient.insert(0, b'1');
                break;
            }
            i -= 1;
            if coefficient[i] == b'9' {
                coefficient[i] = b'0';
            } else {
                coefficient[i] += 1;
                break;
            }
        }
    }
    if coefficient.is_empty() {
        coefficient.push(b'0');
    }
    let coefficient = String::from_utf8(coefficient).unwrap_or_default();
    let exp = LITERAL_ETINY + coefficient.len() as i128 - 1;
    match coefficient.split_at(1) {
        (leading, "") => assemble_scientific(sign, leading, exp),
        (leading, rest) => assemble_scientific(sign, &format!("{leading}.{rest}"), exp),
    }
}

/// Render a nonzero literal's normalized mantissa (`leading[.rest]`, from
/// [`normalize_extreme_literal_mantissa`]) as jq's bare-integer or expanded-
/// decimal form, once the caller has confirmed `shifted_exp` is `0` or in
/// `-6..=-1` (#1226) -- the same window #1207 established for the
/// zero-mantissa case, extended here to any nonzero mantissa.
///
/// String-based, not value-based: `50e-1` and `5e0` parse to the identical
/// `f64` (`5.0`), but real jq renders them differently (`5.0` vs `5`) --
/// only the literal's own mantissa digits, not the parsed value, can tell
/// them apart. This replaced the previous value-only `format_decimal_jq`
/// (rounding to the shortest round-tripping precision, then trimming
/// trailing zeros), which could never have reconstructed `50e-1`'s own
/// trailing zero for exactly this reason.
///
/// - `shifted_exp == 0`: no decimal-point shift needed -- `rest` empty
///   renders as the bare `leading` digit (`0.5e1`'s mantissa `"5"` -> `5`);
///   `rest` non-empty keeps the mantissa's own decimal point in place
///   (`50e-1`'s mantissa `"5.0"` -> `5.0`, `15e-1`'s mantissa `"1.5"` ->
///   `1.5`).
/// - `shifted_exp` in `-6..=-1`: expand to `0.` followed by
///   `-shifted_exp - 1` zeros and then the mantissa's own digits
///   (`100e-7`'s mantissa `"1.00"` at shifted exponent `-5` -> `0.` + 4
///   zeros + `"1"` + `"00"` = `0.0000100`, preserving both the leading-zero
///   padding *and* the mantissa's own trailing zeros -- oracle-verified).
fn format_shifted_mantissa(sign: &str, mantissa_str: &str, shifted_exp: i128) -> String {
    let (leading, rest) = mantissa_str.split_once('.').unwrap_or((mantissa_str, ""));
    if shifted_exp == 0 {
        return join_sign_digits_with_optional_point(sign, leading, rest);
    }
    debug_assert!(
        (-6..=-1).contains(&shifted_exp),
        "caller only reaches here for shifted_exp == 0 or -6..=-1, got {shifted_exp}"
    );
    let zero_pad = usize::try_from(-shifted_exp - 1).unwrap_or(0);
    format!("{sign}0.{}{leading}{rest}", "0".repeat(zero_pad))
}

/// Join a sign and a digit string split at the decimal point, omitting the
/// point entirely when nothing follows it -- shared by
/// [`format_shifted_mantissa`]'s `shifted_exp == 0` arm and
/// [`format_positive_shifted_plain`] below, which both need to decide
/// between a bare integer (`123`) and a decimal (`123.45`) from the same
/// `(before, after)` split, so the two can't independently drift on how an
/// empty fractional remainder is spelled (#106, code review).
fn join_sign_digits_with_optional_point(sign: &str, before: &str, after: &str) -> String {
    if after.is_empty() {
        format!("{sign}{before}")
    } else {
        format!("{sign}{before}.{after}")
    }
}

/// Render a nonzero literal's normalized mantissa in plain (non-scientific)
/// decimal form for a *positive* shifted exponent (#1244), when the
/// literal's own given significant digits (`digit_count`) are enough to
/// cover the value's whole integer part without fabricating an unstated
/// trailing digit -- i.e. `shifted_exp < digit_count`, oracle-verified
/// against jq 1.7.1 as the exact condition real jq itself uses. Returns
/// `None` when that condition doesn't hold (caller falls back to
/// scientific notation).
///
/// **Caller contract (#1274/#3257):** `mantissa_str`'s own digit count must
/// equal `digit_count` exactly. `normalize_extreme_literal_mantissa` always
/// returns every given digit now (#3257 removed the render cap #1274's own
/// history section here used to warn callers about), so this holds
/// unconditionally; this function's `split_pos > digits.len()` check
/// remains as defense in depth, not the primary correctness mechanism.
///
/// `mantissa_str` is `"d"` or `"d.ddd"` (one leading digit,
/// `normalize_extreme_literal_mantissa`'s normalized form) -- concatenating
/// its digits and re-inserting the decimal point `shifted_exp + 1` places
/// in gives the value's natural, un-normalized digit layout
/// (`"1.20000000000"` at shifted exponent `9` re-splits to
/// `"1200000000.00"`, matching real jq's own `120000000000e-2` ->
/// `1200000000.00`).
fn format_positive_shifted_plain(
    sign: &str,
    mantissa_str: &str,
    shifted_exp: i128,
    digit_count: i128,
) -> Option<String> {
    debug_assert!(
        shifted_exp > 0,
        "caller only reaches here for a positive shifted exponent, got {shifted_exp}"
    );
    if shifted_exp >= digit_count {
        return None;
    }
    let (leading, rest) = mantissa_str.split_once('.').unwrap_or((mantissa_str, ""));
    let digits = format!("{leading}{rest}");
    let split_pos = usize::try_from(shifted_exp + 1).ok()?;
    if split_pos > digits.len() {
        return None;
    }
    let (before, after) = digits.split_at(split_pos);
    Some(join_sign_digits_with_optional_point(sign, before, after))
}

// ---------------------------------------------------------------------------
// Shared container storage (#3000, #2999)
// ---------------------------------------------------------------------------
//
// `OwnedValue::Array` and `OwnedValue::Object` hold their storage behind one
// pointer each, wrapped in [`ArrayOf`] / [`ObjectMapOf`]. Two facts fall out
// of that pointer and both matter:
//
// 1. **Width** (#3000). `IndexMap` is 72 bytes inline and made `Object` the
//    widest arm of `OwnedValue` *and* of `lazy::JqValue`, so every value of
//    either -- every array element, map entry and bare `Null` -- was 72
//    bytes. Behind a pointer, `size_of::<OwnedValue>()` is 32: a 55% cut on
//    every element of every `Vec<OwnedValue>`, on every route.
// 2. **Sharing** (#2999). In the shipped build that pointer is an `Rc`, so
//    `OwnedValue::clone()` is a refcount bump per container rather than a
//    deep copy, and the copy happens lazily -- `DerefMut` runs
//    `Rc::make_mut`, which clones the storage only if another handle still
//    shares it. The write routes that must keep an unmutated document
//    beside a written one (`assign_one`, `fork_rhs_over_paths`,
//    the `Iterate` fan-out in `set_path`) used to deep-copy the whole tree
//    for that separation; now they copy exactly the spine they write.
//
// Copy-on-write is invisible to callers in every way but cost: the only
// `unsafe` in the containers is the by-value move out of `ObjectMapOf`
// (#5782), which reads each field once and aliases nothing, so a `&mut` into
// one handle can never alias another, and no `Send`/`Sync` bound exists anywhere the values travel
// (`main` runs evaluation on one spawned thread), which is why this is `Rc`
// and not `Arc`. The one behavioural surface is *when* a copy happens, and
// [`share_stats`](super::share_stats) records every forced one with its call
// site so that question is answered by a list, not an A/B.
//
// **One definition for both enums, deliberately.** `JqValue::try_from_owned`
// converts an `OwnedValue` tree into a `JqValue` tree one node at a time,
// freeing each source map and immediately allocating the destination one. If
// the two `Object` arms are not the *same* wrapper type, those two heap chunks
// differ in size and the allocator cannot recycle: #3000's first form boxed
// only `OwnedValue` and measured 15% less live heap at peak with 23% more RSS
// on `wide_10mb | to_entries` -- ~290 bytes of allocator hole per entry
// object. Both enums use `ObjectMapOf`, so a change here moves both at once.

/// Report a forced copy-on-write to [`share_stats`](super::share_stats),
/// attributed to the wrapper method's caller. One spelling for every
/// instrumented path, so the `cfg` gate cannot drift between them; expands
/// to nothing in the shipped build.
macro_rules! note_forced_copy {
    ($kind:ident) => {
        #[cfg(any(test, feature = "share-stats"))]
        super::share_stats::forced(super::share_stats::Kind::$kind);
    };
}

/// Outcome of one step in iterative container teardown (#8129).
#[doc(hidden)]
pub enum TeardownStep<V> {
    /// No unique container child remains; the container now holds only empty
    /// or shared storage and can be dropped without recursing.
    Done,
    /// `0` is the container's last unique container child; the container now
    /// holds only empty or shared storage and can be dropped immediately
    /// before descending into the child (tail call).
    Tail(V),
    /// `0` is the next unique container child to descend into, and at least
    /// one more unique container child remains in the container. If the caller
    /// passed `Some(parent)`, it was stored in the slot the child just vacated
    /// without allocating.
    Descend(V),
}

/// How a container's `Drop` takes a deeply nested value apart without
/// recursing once per level (#5782) and without allocating a heap worklist
/// (#8129).
///
/// [`ArrayOf`] and [`ObjectMapOf`] drop through this trait: a value built
/// millions of levels deep (`reduce range(10000000) as $i ([]; .[0] = .)`)
/// would otherwise overflow the native stack in drop glue, which `Drop`
/// cannot refuse. Only [`OwnedValue`] sets [`ITERATIVE`](Self::ITERATIVE),
/// so every other instantiation compiles the teardown away.
///
/// Not part of the supported API: `#[doc(hidden)]`, and
/// [`teardown_step`](Self::teardown_step) mutates and empties the value it is
/// called on, which is only correct for a value that is about to be dropped.
#[doc(hidden)]
pub trait Teardown: Sized {
    /// Whether dropping a container of `Self` runs the iterative teardown.
    const ITERATIVE: bool = false;

    /// Whether `self` is a container this handle is the last holder of the
    /// storage of (the array block, the map, or a repeated key's side list),
    /// so that taking it apart moves children out of storage nothing else
    /// reads.
    #[inline]
    fn is_unique_container(&self) -> bool {
        false
    }

    /// Whether `self` is a non-empty container: the only kind of child that
    /// can lead to a deep value, so a container with none needs no teardown.
    #[inline]
    fn is_nonempty_container(&self) -> bool {
        false
    }

    /// Take one step of iterative teardown on `self`: drop scalars, empty
    /// containers, and shared handles inline, and return the next unique
    /// container child to visit. When another unique container child still
    /// remains in `self`, take `parent` (if `Some`) and store it in the slot
    /// the returned child just vacated without allocating.
    #[inline]
    fn teardown_step(&mut self, parent: &mut Option<Self>) -> TeardownStep<Self> {
        let _ = parent;
        TeardownStep::Done
    }

    /// Pop the parent link stored in `self` by an earlier
    /// [`teardown_step`](Self::teardown_step).
    #[inline]
    fn teardown_pop_parent(&mut self) -> Option<Self> {
        None
    }

    /// Give `map`, which has no side data yet, the side data that every object whose keys all
    /// have the note `rest` shares (#6547). `false` when `Self` has none to share.
    #[inline]
    fn share_note_of_alike_keys(map: &mut ObjectMapOf<Self>, rest: &KeyNote) -> bool {
        let _ = (map, rest);
        false
    }
}

/// [`OwnedValue::Object`]'s backing store: [`ObjectMapOf`] over `OwnedValue`.
pub type ObjectMap = ObjectMapOf<OwnedValue>;

/// A handle on one node of a source YAML document (ADR-0030 P2, #5429): which document
/// ([`doc`](Self::doc), a slot the presentation gate hands out per evaluated document) and which
/// node of it ([`node`](Self::node), the node's balanced-parentheses position plus one, so that
/// `Option<SrcRef>` stays eight bytes). Stamping one is O(1) and reads nothing but the cursor;
/// what the node carries (tag, comment, anchor, quoting) is resolved only at output, and only for
/// nodes that reach it.
///
/// **Internal and unstable**, as [`NodeSource`] is.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SrcRef {
    /// The presentation gate's slot for the document the node belongs to.
    pub doc: u32,
    /// The node's balanced-parentheses position, plus one.
    pub node: core::num::NonZeroU32,
}

impl SrcRef {
    /// The handle of the node at balanced-parentheses position `bp_position` of document slot
    /// `doc`, or `None` for a position past `u32::MAX - 1` (a multi-GiB document), whose node
    /// then keeps no presentation rather than a wrong one.
    #[inline]
    pub fn at(doc: u32, bp_position: usize) -> Option<Self> {
        let node = u32::try_from(bp_position).ok()?.checked_add(1)?;
        Some(Self {
            doc,
            node: core::num::NonZeroU32::new(node)?,
        })
    }

    /// The balanced-parentheses position of the node this names.
    #[inline]
    pub fn bp_position(self) -> usize {
        self.node.get() as usize - 1
    }
}

/// Source-document origin and optional presentation handles carried beside
/// an owned container ([`ArrayOf`] or [`ObjectMapOf`]) in yq mode (ADR-0030,
/// #7243).
///
/// Stored behind `Option<Rc<NodeSource>>` so containers with no source metadata
/// (every `jq`-mode value and every freshly synthesized container) pay zero
/// heap allocation while keeping [`ArrayVec`] at 24 bytes, [`ObjectMap`] at
/// 16 bytes, and [`OwnedValue`] at 32 bytes.
///
/// **Internal and unstable.** `pub` only so the `succinctly` binary crate can
/// attach and read it; hidden from the docs, outside any semver promise, and
/// expected to change shape as further ADR-0030 P2 slices land.
#[doc(hidden)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSource {
    /// Zero-based document index within the input stream (`di`).
    pub doc_index: u32,
    /// Zero-based file index across input files (`fi`).
    pub file_index: u32,
    /// The source node the container itself is a copy of, when it is one
    /// (`None` for origin-only metadata).
    pub node: Option<SrcRef>,
    /// A built array's per-element handles, or a built mapping's per-entry
    /// handles in its entry order (ADR-0030 P2, #5429): element or entry `i`
    /// is a copy of node `elems[i]`, or of no node. One entry per element of
    /// the window (or entry of the mapping) the handle sits beside; every
    /// mutation clears the handle with the table, so a table never outlives
    /// the elements it describes.
    pub elems: Option<alloc::rc::Rc<[Option<SrcRef>]>>,
    /// Where the window's handles start in [`elems`](Self::elems) (ADR-0030 P2 decision 4,
    /// #5429): a slice of an array with a table shares the table and moves this, so element `i`
    /// of the slice is `elems[elems_start + i]`. It accumulates across the copy a slice makes
    /// past `JQ_SLICE_OFFSET_LIMIT`, a slice of a slice and a cut, which never copy the table.
    pub elems_start: u32,
    /// How many elements the window this source sits beside held when the table was made or
    /// sliced: a window of another length (one a write grew without clearing the source) reads
    /// no handle ([`elem_refs`](Self::elem_refs)).
    pub elems_len: u32,
    /// What the container's node was written as, for a write that encodes it (#9420,
    /// `node_text`).
    pub(crate) text: Option<alloc::rc::Rc<super::node_text::NodeText>>,
    /// Whether this container was written in YAML flow style (step 5d of ADR-0034, #6547):
    /// carried on a collection key handed out by `to_entries`, so `with_entries` and
    /// `from_entries` keep the key's own flow style and `to_entries` after a mapping copy
    /// (`. + {} | to_entries`) still prints it in flow style. Cleared automatically on any
    /// mutation of the container (`clear_source`).
    pub flow: bool,
}

impl NodeSource {
    /// Creates an origin-only source handle for document `doc_index` in file
    /// `file_index`, with no presentation node attached.
    #[inline]
    pub const fn origin(doc_index: u32, file_index: u32) -> Self {
        Self {
            doc_index,
            file_index,
            node: None,
            elems: None,
            elems_start: 0,
            elems_len: 0,
            text: None,
            flow: false,
        }
    }

    /// Attaches a presentation `node` handle and returns the updated
    /// source metadata.
    #[inline]
    pub const fn with_node(mut self, node: SrcRef) -> Self {
        self.node = Some(node);
        self
    }

    /// Marks whether this container was written in YAML flow style (step 5d of ADR-0034, #6547).
    #[inline]
    pub const fn with_flow(mut self, flow: bool) -> Self {
        self.flow = flow;
        self
    }

    /// Attaches a built array's per-element (or a built mapping's per-entry)
    /// handles and returns the updated source metadata.
    #[inline]
    pub fn with_elems(mut self, elems: alloc::rc::Rc<[Option<SrcRef>]>) -> Self {
        self.elems_start = 0;
        self.elems_len = checked_array_u32(elems.len());
        self.elems = Some(elems);
        self
    }

    /// The handles of the `len` elements (or entries) of the window this source sits beside, one
    /// for each, or `None` where it carries no table or was made for a window of another length.
    #[inline]
    pub fn elem_refs(&self, len: usize) -> Option<&[Option<SrcRef>]> {
        if self.elems_len as usize != len {
            return None;
        }
        let start = self.elems_start as usize;
        self.elems.as_deref()?.get(start..start.checked_add(len)?)
    }

    /// The source of elements `from..from + len` of the window this source sits beside, a proper
    /// sub-range of its `window` elements (ADR-0030 P2 decision 4, #5429): the same table, from a
    /// later start. `None` where there is no table to share, or it was made for another window.
    /// The slice is no node of any document, so it keeps neither [`node`](Self::node) nor an origin.
    fn sliced(&self, window: usize, from: usize, len: usize) -> Option<Self> {
        let elems = self.elems.as_ref()?;
        if self.elems_len as usize != window || from.checked_add(len)? > window {
            return None;
        }
        Some(Self {
            doc_index: 0,
            file_index: 0,
            node: None,
            elems: Some(alloc::rc::Rc::clone(elems)),
            elems_start: u32::try_from(self.elems_start as usize + from).ok()?,
            elems_len: u32::try_from(len).ok()?,
            text: None,
            flow: false,
        })
    }
}

/// The source of elements `from..from + len` of a `window`-element array whose source is `src`
/// (ADR-0030 P2 decision 4, #5429), for a proper sub-range: out of line, so that a slice of an
/// array with no source (every jq-mode array) pays one null check.
#[cold]
#[inline(never)]
fn sliced_source_cold(
    src: &alloc::rc::Rc<NodeSource>,
    window: usize,
    from: usize,
    len: usize,
) -> Option<alloc::rc::Rc<NodeSource>> {
    if len == 0 {
        return None;
    }
    src.sliced(window, from, len).map(alloc::rc::Rc::new)
}

#[cold]
#[inline(never)]
#[track_caller]
fn array_len_overflow() -> ! {
    panic!("array length exceeds u32::MAX");
}

#[inline]
#[track_caller]
fn checked_array_u32(n: usize) -> u32 {
    match u32::try_from(n) {
        Ok(v) => v,
        Err(_) => array_len_overflow(),
    }
}

#[cold]
#[inline(never)]
fn drop_source_cold(src: &mut Option<alloc::rc::Rc<NodeSource>>) {
    *src = None;
}

#[cold]
#[inline(never)]
fn drop_rc_source_cold(src: alloc::rc::Rc<NodeSource>) {
    drop(src);
}

#[inline]
fn clear_source_opt(src: &mut Option<alloc::rc::Rc<NodeSource>>) {
    if src.is_some() {
        drop_source_cold(src);
    }
}

#[cold]
#[inline(never)]
fn clone_source_cold(src: &alloc::rc::Rc<NodeSource>) -> alloc::rc::Rc<NodeSource> {
    alloc::rc::Rc::clone(src)
}

#[inline]
fn clone_source_opt(src: &Option<alloc::rc::Rc<NodeSource>>) -> Option<alloc::rc::Rc<NodeSource>> {
    src.as_ref().map(clone_source_cold)
}

/// The backing store for an array-valued enum arm: a window over a `Vec<V>`
/// held behind a single refcounted pointer (#2999, #6659), the array twin of
/// [`ObjectMapOf`].
///
/// Before #2999 `OwnedValue::Array` held its `Vec` inline (24 bytes, never
/// the widest arm, so no width was at stake). Sharing is the entire reason
/// for this wrapper: the 200,000-element array in #2976's repro *is* the
/// spine of `.[(0,1)] = 0`, and without element-level sharing keeping the
/// pristine document beside the written one meant copying every element.
/// With it, `pristine.clone()` bumps one refcount and the first write copies
/// the one `Vec` -- 32 bytes per element, and for nested containers a
/// refcount bump each, never their contents.
///
/// **A window, as jq's `jv` is (#6659, ADR-0029).** The handle names the
/// elements `start..start + len` of the shared `Vec`, so a slice `.[a:b]` is a
/// refcount bump ([`slice`](Self::slice)), not a copy of the range. Before
/// this, a loop peeling one element per step (`def f: .[1:] | f`, `while`,
/// `recurse`) copied the tail on every step and ran in quadratic time and
/// memory where jq is linear. jq's `jv` carries the same `offset`/`size`
/// pair, and [`slice`](Self::slice) follows `jvp_array_slice`'s rules
/// exactly, because [`ptr_eq`](Self::ptr_eq) is `jv_identical` and the embed
/// table and the resolver read it.
///
/// **One block (#7260).** The storage is a single heap block -- reference
/// count, length, capacity, then the elements -- as jq's `jvp_array` is, not
/// an `Rc` around a `Vec` (two blocks per array; see `array_block`'s module
/// docs); an array of 16 KiB or more made from a `Vec` keeps that `Vec`'s
/// buffer behind a small block instead of copying it. An empty `[]` is still
/// one block (the 24-byte header), so a fresh
/// empty array is a node of its own, as `jv_array()` is. The window adds two
/// words to the handle (24 bytes, the width of `OwnedValue::String`'s
/// payload, so `OwnedValue` stays 32) and nothing to the heap.
///
/// Same transparency contract as [`ObjectMapOf`] for reads: [`Deref`] to the
/// window's elements (a `[V]`), all three [`IntoIterator`] forms,
/// [`From`]/[`FromIterator`]/[`Extend`], and a `Debug` that prints the bare
/// elements. A write that keeps the length writes through [`DerefMut`] (a
/// `&mut [V]`); one that grows, shrinks or reorders the `Vec` itself goes
/// through [`make_vec`](Self::make_vec). Only *construction* from a bare
/// `Vec` needs `.into()` (or [`OwnedValue::array_from`]).
///
/// # Panics
///
/// The window's length is a `u32` (ADR-0030's carrier 2a, #7243), so an
/// array of more than `u32::MAX` (4,294,967,295) elements cannot be
/// represented: building one ([`From<Vec<V>>`](From), [`FromIterator`],
/// [`from_slice`](Self::from_slice), ...) or growing one past it
/// ([`push`](Self::push), [`Extend`], a [`make_vec`](Self::make_vec) loan
/// that ends longer) panics with `array length exceeds u32::MAX`. That is
/// 128 GiB of 32-byte values, the same ceiling [`FieldMap`] already asserts
/// for field positions.
pub struct ArrayOf<V: Teardown> {
    inner: ArrayInnerOf<V>,
    /// Index in `inner` of the window's first element.
    ///
    /// Bounded below [`JQ_SLICE_OFFSET_LIMIT`] (65,536), so `u32` always holds
    /// it; narrowing `start` and `len` from `usize` to `u32` frees one word in
    /// the 24-byte handle for `src` (ADR-0030, #7243).
    start: u32,
    /// How many elements the window holds (at most `u32::MAX`, matching
    /// [`FieldMap`]'s `u32` field-index ceiling).
    ///
    /// Invariant, on which [`Deref`]'s unchecked slice relies:
    /// `start as usize + len as usize <= inner.len()`. Everything that changes
    /// `inner`'s length zeroes the window first and sets it again after, so
    /// neither a destructor that panics part-way through a `truncate` or
    /// `drain` nor a [`make_vec`](Self::make_vec) guard leaked with
    /// `mem::forget` can leave a dangling window: at worst an empty one.
    len: u32,
    /// Optional source-document origin and presentation node handle carried
    /// beside this array in yq mode (ADR-0030, #7243). Always `None` in `jq`
    /// mode. Held in `ManuallyDrop` and released via a cold helper in `Drop`
    /// so `OwnedValue`'s drop glue inlines no `Rc` bookkeeping (#5868).
    src: ManuallyDrop<Option<alloc::rc::Rc<NodeSource>>>,
}

/// [`OwnedValue::Array`]'s backing store: [`ArrayOf`] over `OwnedValue`.
/// (Unrelated to the `arrayvec` crate.)
pub type ArrayVec = ArrayOf<OwnedValue>;

/// [`ArrayOf`]'s inner representation: refcounted, and released by
/// [`ArrayOf`]'s own `Drop` rather than by drop glue, so that releasing the
/// last handle -- the block's `drop_slow`, which drops every element -- runs
/// inside a level of `drop_depth`'s count (#5868).
type ArrayInnerOf<V> = ManuallyDrop<array_block::Block<V>>;

pub use array_block::ArrayReserveError;
pub(crate) use array_block::EXTERNAL_MIN_BYTES as ARRAY_EXTERNAL_MIN_BYTES;

/// The offset at which jq stops making a slice a view: `jv.offset` is 16
/// bits, so `jvp_array_slice` copies a range starting this many elements or
/// more into its array's storage into a new array (#5103). A copy is a fresh
/// node to `jv_identical`, which is why [`ArrayOf::slice`] copies here too.
pub(crate) const JQ_SLICE_OFFSET_LIMIT: usize = 1 << 16;

/// The bounds check [`ArrayOf::slice`] and [`ArrayOf::cut`] make before
/// building a window that [`Deref`] reads unchecked: a hard `assert!`, so a
/// bad range panics in every build rather than reading past the `Vec`.
#[inline]
#[track_caller]
fn assert_window_range(range: &core::ops::Range<usize>, len: usize) {
    assert!(
        range.start <= range.end && range.end <= len,
        "array window range {range:?} out of bounds for length {len}"
    );
}

impl<V: Teardown> ArrayOf<V> {
    /// An empty array.
    #[inline]
    pub fn new() -> Self {
        Self::with_capacity(0)
    }

    /// An empty array with room for `capacity` elements.
    #[inline]
    pub fn with_capacity(capacity: usize) -> Self {
        Self::from_block(array_block::Block::with_capacity(capacity))
    }

    /// Slots the storage behind this array holds: a test reads it to pin
    /// that an array is built at its size, which a peak RSS cannot do
    /// deterministically (#8433).
    #[cfg(test)]
    pub(crate) fn storage_capacity(&self) -> usize {
        self.inner.capacity()
    }

    /// Bytes of the inline block behind this array, or `None` if external (#8568).
    #[cfg(test)]
    pub(crate) fn storage_inline_bytes(&self) -> Option<usize> {
        self.inner.inline_bytes()
    }

    /// The whole of `block` as a window.
    #[inline]
    #[track_caller]
    fn from_block(block: array_block::Block<V>) -> Self {
        let len = checked_array_u32(block.len());
        Self {
            inner: ManuallyDrop::new(block),
            start: 0,
            len,
            src: ManuallyDrop::new(None),
        }
    }

    /// An array of exactly `items`, in one allocation: the literal-sized
    /// constructor (`[path, leaf]` events, #7260) that a `vec![..].into()`
    /// would build as a `Vec` and then move into a block.
    #[inline]
    pub fn from_array<const N: usize>(items: [V; N]) -> Self {
        Self::from_block(array_block::Block::from_array(items))
    }

    /// An array of `vec[start..]` at its exact size, leaving `vec` truncated
    /// to `start` with its buffer intact for reuse (#8568).
    #[inline]
    pub(crate) fn from_vec_tail(vec: &mut Vec<V>, start: usize) -> Self {
        Self::from_block(array_block::Block::from_vec_tail(vec, start))
    }

    /// Take this handle's block out of a wrapper whose `Drop` will not run.
    #[inline]
    #[allow(unsafe_code)] // moves the non-`Copy` fields out of a wrapper that has a `Drop`
    fn into_block(self) -> (array_block::Block<V>, core::ops::Range<usize>) {
        let this = ManuallyDrop::new(self);
        let start = this.start as usize;
        let window = start..start + this.len as usize;
        // Named exhaustively so a field added later is a compile error here
        // rather than a leak in every by-value conversion.
        let Self {
            inner,
            start: _,
            len: _,
            src,
        } = &*this;
        // SAFETY: `this` is never dropped and never used again, so each field
        // is read out once (`src` is released here) while the wrapper's `Drop`
        // cannot run.
        let (block, src) = unsafe {
            (
                core::ptr::read(&raw const **inner),
                core::ptr::read(&raw const **src),
            )
        };
        if let Some(rc) = src {
            drop_rc_source_cold(rc);
        }
        (block, window)
    }

    /// Returns the source-document origin and optional presentation node handle
    /// attached to this array, if any (ADR-0030, #7243).
    #[doc(hidden)]
    #[inline]
    pub fn source(&self) -> Option<&NodeSource> {
        self.src.as_deref()
    }

    /// Returns the shared `Rc` to this array's source handle, if any.
    #[doc(hidden)]
    #[inline]
    pub fn source_rc(&self) -> Option<&alloc::rc::Rc<NodeSource>> {
        self.src.as_ref()
    }

    /// Attaches `src` to this array, replacing any previous source handle.
    #[doc(hidden)]
    #[inline]
    pub fn set_source(&mut self, src: alloc::rc::Rc<NodeSource>) {
        *self.src = Some(src);
    }

    /// Attaches `src` to this array and returns it.
    #[doc(hidden)]
    #[inline]
    pub fn with_source(mut self, src: alloc::rc::Rc<NodeSource>) -> Self {
        *self.src = Some(src);
        self
    }

    /// Drops any source handle attached to this array.
    #[doc(hidden)]
    #[inline]
    pub fn clear_source(&mut self) {
        clear_source_opt(&mut self.src);
    }

    /// Whether `self` and `other` are two handles on the *same* node --
    /// real jq's `jv_identical` for arrays, which compares the storage
    /// pointer, the offset and the size. The embed table (#2889) reads it to
    /// recognize a container that is still some document node's own
    /// unmodified value, and `jq_identical` short-circuits `==` on it.
    ///
    /// Two windows on one `Vec` are the same node only when they name the
    /// same range: `.[0:2]` taken twice is one node, as in jq, and `.[1:]`
    /// is not the array it was cut from.
    ///
    /// Sound as an identity test precisely because a write through either
    /// handle copies first ([`DerefMut`], [`make_vec`](Self::make_vec)):
    /// while the answer is `true`, neither handle has been written through
    /// since they were split. Source handles (ADR-0030) are metadata, not
    /// storage identity, and are ignored here.
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        self.inner.ptr_eq(&other.inner) && self.start == other.start && self.len == other.len
    }

    /// Whether another handle currently shares this storage, i.e. whether
    /// the next write through this handle will copy it.
    #[inline]
    pub fn is_shared(&self) -> bool {
        self.inner.strong_count() > 1
    }

    /// The node this handle is, as a key: equal for two handles exactly when
    /// [`ptr_eq`](Self::ptr_eq) holds, so a walk that meets one node from
    /// several parents can count it once (#7946).
    #[inline]
    pub(crate) fn storage_key(&self) -> (usize, usize, usize) {
        (self.inner.addr(), self.start as usize, self.len as usize)
    }

    /// How many handles share this storage, this one included.
    #[inline]
    pub fn handles(&self) -> usize {
        self.inner.strong_count()
    }

    /// The storage, the window, and the source slot, if this handle owns the
    /// storage alone.
    #[inline]
    #[allow(clippy::type_complexity)] // STYLE-0004: internal borrow-split tuple for unique ArrayOf fields
    fn unique_parts(
        &mut self,
    ) -> Option<(
        array_block::UniqueBlock<'_, V>,
        &mut u32,
        &mut u32,
        &mut Option<alloc::rc::Rc<NodeSource>>,
    )> {
        let Self {
            inner,
            start,
            len,
            src,
        } = self;
        inner.get_mut().map(|vec| (vec, start, len, &mut **src))
    }

    /// Take one step of iterative teardown (#5782, #8129): drop scalars,
    /// empty containers, and shared handles inline, and store `parent` in the
    /// slot just vacated when another unique container child remains (no
    /// allocation). Elements outside the window are this storage's too, and
    /// are taken apart with the rest.
    fn teardown_step(&mut self, parent: &mut Option<V>) -> TeardownStep<V> {
        let Some((mut vec, start, len, src)) = self.unique_parts() else {
            return TeardownStep::Done;
        };
        // Zeroed first: a child's release can run a destructor.
        *start = 0;
        *len = 0;
        clear_source_opt(src);
        while let Some(child) = vec.pop() {
            if !child.is_unique_container() {
                continue;
            }
            while vec.last().is_some_and(|v| !v.is_unique_container()) {
                drop(vec.pop());
            }
            if vec.is_empty() {
                return TeardownStep::Tail(child);
            }
            if let Some(prev) = parent.take() {
                // `vec` just popped `child`, so it has spare capacity for the
                // parent link without allocating.
                vec.push(prev);
            }
            return TeardownStep::Descend(child);
        }
        TeardownStep::Done
    }

    /// Pop the parent link stored in this array by [`teardown_step`](Self::teardown_step).
    fn teardown_pop_parent(&mut self) -> Option<V> {
        let (mut vec, _, _, _) = self.unique_parts()?;
        vec.pop()
    }
}

impl<V: Teardown + Clone> ArrayOf<V> {
    /// The elements `range` of this window (positions relative to the
    /// window, already resolved and clamped by the caller), as jq's
    /// `jvp_array_slice` makes them:
    ///
    /// - an empty range is a fresh `[]`, never a view (`jv_array()`);
    /// - the whole window is this array itself, the same node;
    /// - a range starting 65,536 (`JQ_SLICE_OFFSET_LIMIT`) or more elements into
    ///   the storage is copied into a new array, a fresh node;
    /// - any other range is a view on the same storage: a refcount bump.
    ///
    /// The elements are shared either way; only the copy's spine is new.
    /// A whole-window slice keeps any attached [`NodeSource`]; a proper
    /// sub-range drops it because the slice is no longer the same node
    /// (ADR-0030 Q5), except for its per-element handles, which the slice
    /// keeps as the same table from a later start (ADR-0030 P2 decision 4).
    /// The whole window wins over the empty-range rule: an
    /// empty slice of an *empty* array is still a fresh `[]` (jq's
    /// `jv_array()`), but it is the whole of the source node's value, so it
    /// keeps the handle; an empty slice of a non-empty array drops it.
    #[must_use]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn slice(&self, range: core::ops::Range<usize>) -> Self {
        // A hard check: the window this builds is read unchecked.
        assert_window_range(&range, self.len as usize);
        let whole_window = range.start == 0 && range.end == self.len as usize;
        if range.start == range.end {
            let empty = Self::new();
            return match &*self.src {
                Some(src) if whole_window => empty.with_source(clone_source_cold(src)),
                _ => empty,
            };
        }
        if whole_window {
            return self.clone();
        }
        let start = self.start as usize + range.start;
        let len = range.end - range.start;
        // ADR-0030 P2 decision 4 (#5429): a slice of an array with per-element handles keeps
        // its elements' handles, the same table from a later start, across the copy below too.
        let src = match &*self.src {
            Some(src) => sliced_source_cold(src, self.len as usize, range.start, len),
            None => None,
        };
        if start >= JQ_SLICE_OFFSET_LIMIT {
            let mut copy = Self::from_slice(&self[range]);
            *copy.src = src;
            return copy;
        }
        Self {
            inner: ManuallyDrop::new(array_block::Block::clone(&self.inner)),
            start: start as u32,
            len: len as u32,
            src: ManuallyDrop::new(src),
        }
    }

    /// `self.slice(outer).slice(inner)`, as jq's two `jvp_array_slice` calls make it, without
    /// copying all of `outer` where the first would (#8425). A first slice starting 65,536 or
    /// more elements into the storage is a copy nothing else holds, and jq's answer is a window
    /// on it at offset `inner.start`. Copying the whole of `outer` kept it alive behind that
    /// window: a loop of `.[$i:][:2]` held a tail per iteration, quadratic memory. So the copy
    /// is cut:
    ///
    /// - to `inner`'s elements alone, at offset 0, where no later slice can tell the offset: it
    ///   is 0 in jq too (`inner.start == 0`), or every later slice of the answer starts below
    ///   65,536 in both (`inner.end <= 65,536`), so each is a view in both;
    /// - otherwise to `outer`'s first `inner.end` elements, so the answer keeps jq's offset and a
    ///   later slice reaching 65,536 into the copy copies, as jq's does
    ///   (`.[65536:][1:] as $x | $x[65535:65536]` is a fresh array in both).
    ///
    /// # Panics
    ///
    /// If `outer` is not within the window, or `inner` within `outer`.
    #[must_use]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn slice_of_slice(
        &self,
        outer: core::ops::Range<usize>,
        inner: core::ops::Range<usize>,
    ) -> Self {
        assert_window_range(&outer, self.len as usize);
        assert_window_range(&inner, outer.end - outer.start);
        let viewed = outer.start == outer.end
            || (outer.start == 0 && outer.end == self.len as usize)
            || self.start as usize + outer.start < JQ_SLICE_OFFSET_LIMIT;
        if viewed {
            return self.slice(outer).slice(inner);
        }
        if inner.start == inner.end {
            return Self::new();
        }
        // ADR-0030 P2 decision 4 (#5429): each copy keeps its elements' handles, as `slice` does.
        let sourced = |mut copy: Self, from: usize| {
            if let Some(src) = &*self.src {
                *copy.src = sliced_source_cold(src, self.len as usize, from, copy.len as usize);
            }
            copy
        };
        if inner.start == 0 || inner.end <= JQ_SLICE_OFFSET_LIMIT {
            let from = outer.start + inner.start;
            return sourced(Self::from_slice(&self[from..outer.start + inner.end]), from);
        }
        sourced(
            Self::from_slice(&self[outer.start..outer.start + inner.end]),
            outer.start,
        )
        .slice(inner)
    }

    /// Narrow this array to `range` of its window in place: the fold step's
    /// cut (#5274). A handle that owns its storage alone moves its window
    /// and drops the cut-off tail at once, without copying a kept element,
    /// as `jvp_array_slice` moves an offset; once the offset would reach
    /// 65,536 (`JQ_SLICE_OFFSET_LIMIT`), where jq copies the range into a new array,
    /// the cut-off head is compacted away instead and the offset starts again
    /// from 0, as the copy's does. A loop that peels one element per step
    /// therefore moves each element at most once per 65,536 cuts, and keeps
    /// fewer than 65,536 cut-off elements alive. A shared handle takes
    /// [`slice`](Self::slice) instead.
    ///
    /// A whole-window cut keeps any attached [`NodeSource`] and every other
    /// cut drops it but for its per-element handles, by [`slice`](Self::slice)'s rules (an empty cut of an
    /// empty array is the whole window). The handle is detached while
    /// elements outside the window are dropped and put back only once the
    /// window is set again, so a destructor that panics part-way leaves the
    /// array without a source rather than an emptied window still claiming
    /// to be the source node.
    ///
    /// # Panics
    ///
    /// If `range` is not within the window (`start <= end <= len`).
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn cut(&mut self, range: core::ops::Range<usize>) {
        let cur_len = self.len as usize;
        assert_window_range(&range, cur_len);
        let whole_window = range.start == 0 && range.end == cur_len;
        if range.start == range.end {
            // Taken out before the old storage drops: a panicking element
            // destructor must not find the handle still attached.
            let kept = if whole_window { self.src.take() } else { None };
            *self = Self::new();
            if let Some(src) = kept {
                *self.src = Some(src);
            }
            return;
        }
        let Some((mut vec, start, len, src)) = self.unique_parts() else {
            *self = self.slice(range);
            return;
        };
        let new_start = *start as usize + range.start;
        let new_len = range.end - range.start;
        // Zeroed while elements are dropped (see `len`'s invariant), and the
        // source detached likewise: if a destructor panics in `truncate` or
        // `drain`, `kept` is dropped by the unwind and the emptied window is
        // left with no handle.
        *start = 0;
        *len = 0;
        // ADR-0030 P2 decision 4 (#5429): a proper cut keeps its elements' handles, as `slice`
        // does.
        let kept = if whole_window {
            src.take()
        } else {
            let sliced = match src.as_ref() {
                Some(old) => sliced_source_cold(old, cur_len, range.start, new_len),
                None => None,
            };
            clear_source_opt(src);
            sliced
        };
        vec.truncate(new_start + new_len);
        if new_start >= JQ_SLICE_OFFSET_LIMIT {
            vec.drain(0..new_start);
            if vec.capacity() > 2 * vec.len() + 16 {
                vec.shrink_to_fit();
            }
        } else {
            *start = new_start as u32;
        }
        *len = new_len as u32;
        *src = kept;
    }

    /// Append `value` to the window, in place when this handle owns its
    /// storage alone: the window keeps its offset and grows by one, as
    /// `jvp_array_write` appends to an unshared view. Anything past the
    /// window in a unique `Vec` is dropped first; a shared window is copied
    /// out as [`make_vec`](Self::make_vec) would.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn push(&mut self, value: V) {
        if let Some((mut vec, start, len, src)) = self.unique_parts() {
            let Some(next_len) = len.checked_add(1) else {
                array_len_overflow();
            };
            let end = *start as usize + *len as usize;
            if end < vec.len() {
                vec.truncate(end);
            }
            clear_source_opt(src);
            vec.push(value);
            *len = next_len;
            return;
        }
        self.extend(core::iter::once(value));
    }

    /// The `Vec` itself, for a write that changes the array's length or
    /// order (`push`, `truncate`, `splice`, `retain`, ...). A shared handle
    /// copies its window into storage of its own first (the copy-on-write
    /// point, recorded like [`DerefMut`]'s); a unique one compacts its
    /// window to the whole `Vec` in place. The returned guard writes the
    /// `Vec`'s new length back into the window when it drops.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn make_vec(&mut self) -> ArrayVecMut<'_, V> {
        self.own_storage();
        let Self {
            inner,
            start,
            len,
            src,
        } = self;
        clear_source_opt(src);
        let mut vec = inner
            .get_mut()
            .expect("own_storage leaves this handle unique");
        let window = *start as usize..*start as usize + *len as usize;
        // Zeroed before any element is dropped, and while the `Vec` is lent
        // out (see `len`'s invariant).
        *start = 0;
        *len = 0;
        if window.start > 0 || window.end < vec.len() {
            vec.truncate(window.end);
            vec.drain(0..window.start);
        }
        ArrayVecMut { vec, len }
    }

    /// Make this handle the only one on its storage, copying its window out
    /// of a shared `Vec` (and nothing outside it) if another handle shares
    /// it.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn own_storage(&mut self) {
        if self.inner.strong_count() > 1 {
            note_forced_copy!(ArrayMakeMut);
            *self = Self::from_slice(&self[..]);
        }
    }

    /// An array of clones of `items`, in one exactly sized allocation.
    #[inline]
    pub fn from_slice(items: &[V]) -> Self {
        Self::from_block(array_block::Block::from_slice(items))
    }

    /// Consume the wrapper, yielding the window's elements as a `Vec` -- by
    /// move when this handle was the last one, by copy otherwise.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn into_vec(mut self) -> Vec<V> {
        let start_idx = self.start as usize;
        let window = start_idx..start_idx + self.len as usize;
        let Some((mut vec, start, len, src)) = self.unique_parts() else {
            note_forced_copy!(ArrayUnwrap);
            return self[..].to_vec();
        };
        *start = 0;
        *len = 0;
        clear_source_opt(src);
        if window.start > 0 || window.end < vec.len() {
            vec.truncate(window.end);
            vec.drain(0..window.start);
        }
        let (block, _) = self.into_block();
        match block.try_into_vec() {
            Ok(vec) => vec,
            Err(_) => unreachable!("the handle was unique a moment ago"),
        }
    }
}

/// [`ArrayOf::make_vec`]'s loan of the storage.
///
/// It has the `Vec` methods an array write uses (`push`, `truncate`,
/// `splice`, `retain`, ...) and derefs to a `[V]` of the elements; dropping it
/// puts the array's length back into the window.
pub struct ArrayVecMut<'a, V> {
    vec: array_block::UniqueBlock<'a, V>,
    len: &'a mut u32,
}

/// A `RangeBounds` over `len` elements as a `Range`, checked as `Vec`'s
/// methods check theirs.
#[track_caller]
fn bounded_range<R: core::ops::RangeBounds<usize>>(
    range: &R,
    len: usize,
) -> core::ops::Range<usize> {
    use core::ops::Bound;
    let start = match range.start_bound() {
        Bound::Included(&n) => n,
        Bound::Excluded(&n) => n.checked_add(1).expect("range start overflows"),
        Bound::Unbounded => 0,
    };
    let end = match range.end_bound() {
        Bound::Included(&n) => n.checked_add(1).expect("range end overflows"),
        Bound::Excluded(&n) => n,
        Bound::Unbounded => len,
    };
    assert!(
        start <= end && end <= len,
        "range {start}..{end} out of bounds for length {len}"
    );
    start..end
}

impl<V> ArrayVecMut<'_, V> {
    /// How many elements there are.
    #[inline]
    #[must_use]
    pub fn len(&self) -> usize {
        self.vec.len()
    }

    /// Whether there is no element.
    #[inline]
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.vec.is_empty()
    }

    /// Slots allocated, used or not.
    #[inline]
    #[must_use]
    pub fn capacity(&self) -> usize {
        self.vec.capacity()
    }

    /// Room for `additional` more elements, or the reason there is none
    /// (`Vec::try_reserve`).
    ///
    /// # Errors
    ///
    /// If the size overflows or the allocator refuses it.
    #[inline]
    pub fn try_reserve(&mut self, additional: usize) -> Result<(), ArrayReserveError> {
        self.vec.try_reserve(additional)
    }

    /// Room for `additional` more elements (`Vec::reserve`).
    #[inline]
    pub fn reserve(&mut self, additional: usize) {
        self.vec.reserve(additional);
    }

    /// Append `value`.
    #[inline]
    pub fn push(&mut self, value: V) {
        self.vec.push(value);
    }

    /// Remove and return the last element.
    #[inline]
    pub fn pop(&mut self) -> Option<V> {
        self.vec.pop()
    }

    /// Drop every element from `len` on.
    #[inline]
    pub fn truncate(&mut self, len: usize) {
        self.vec.truncate(len);
    }

    /// Drop every element.
    #[inline]
    pub fn clear(&mut self) {
        self.vec.clear();
    }

    /// Insert `value` at `index`, shifting the rest right.
    ///
    /// # Panics
    ///
    /// If `index > len`.
    #[inline]
    #[track_caller]
    pub fn insert(&mut self, index: usize, value: V) {
        self.vec.insert(index, value);
    }

    /// Remove and return the element at `index`, shifting the rest left.
    ///
    /// # Panics
    ///
    /// If `index >= len`.
    #[inline]
    #[track_caller]
    pub fn remove(&mut self, index: usize) -> V {
        self.vec.remove(index)
    }

    /// Append every item of `iter`.
    #[inline]
    pub fn extend<I: IntoIterator<Item = V>>(&mut self, iter: I) {
        self.vec.extend(iter);
    }

    /// Keep only the elements `keep` answers `true` for, in order.
    #[inline]
    pub fn retain<F: FnMut(&V) -> bool>(&mut self, keep: F) {
        self.vec.retain(keep);
    }

    /// Replace the elements in `range` with `replacement`'s (`Vec::splice`,
    /// the removed elements dropped).
    ///
    /// # Panics
    ///
    /// If `range` is out of bounds.
    #[inline]
    #[track_caller]
    pub fn splice<R, I>(&mut self, range: R, replacement: I)
    where
        R: core::ops::RangeBounds<usize>,
        I: IntoIterator<Item = V>,
    {
        let range = bounded_range(&range, self.len());
        self.vec.splice(range, replacement);
    }

    /// Drop the elements in `range` (`Vec::drain`, the drained elements
    /// dropped).
    ///
    /// # Panics
    ///
    /// If `range` is out of bounds.
    #[inline]
    #[track_caller]
    pub fn drain<R: core::ops::RangeBounds<usize>>(&mut self, range: R) {
        let range = bounded_range(&range, self.len());
        self.vec.drain(range);
    }

    /// Grow to `new_len` with clones of `value`, or truncate to it.
    #[inline]
    pub fn resize(&mut self, new_len: usize, value: V)
    where
        V: Clone,
    {
        self.vec.resize(new_len, value);
    }
}

impl<V> Deref for ArrayVecMut<'_, V> {
    type Target = [V];

    #[inline]
    fn deref(&self) -> &[V] {
        &self.vec
    }
}

impl<V> DerefMut for ArrayVecMut<'_, V> {
    #[inline]
    fn deref_mut(&mut self) -> &mut [V] {
        &mut self.vec
    }
}

/// Transparent, as [`ArrayOf`]'s is: the elements.
impl<V: core::fmt::Debug> core::fmt::Debug for ArrayVecMut<'_, V> {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&**self, f)
    }
}

impl<V> Drop for ArrayVecMut<'_, V> {
    #[inline]
    fn drop(&mut self) {
        *self.len = checked_array_u32(self.vec.len());
    }
}

// Hand-written rather than derived: a derive would put a `V: Default` /
// `V: Clone` bound on the *container*, but an empty or cloned one needs
// nothing of its value type beyond what the clone itself needs.
// `OwnedValue` has no `Default` at all, so `#[derive(Default)]` would not
// even compile here.
impl<V: Teardown> Default for ArrayOf<V> {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

/// A refcount bump: the copy is deferred to the first write through either
/// handle. The clone is the same node ([`ArrayOf::ptr_eq`]).
impl<V: Teardown + Clone> Clone for ArrayOf<V> {
    #[inline]
    fn clone(&self) -> Self {
        Self {
            inner: self.inner.clone(),
            start: self.start,
            len: self.len,
            src: ManuallyDrop::new(clone_source_opt(&self.src)),
        }
    }
}

impl<V: Teardown + PartialEq> PartialEq for ArrayOf<V> {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

/// Transparent, so `{:?}` on an `OwnedValue` prints the bare elements exactly
/// as it did before the wrapper existed. A derived `Debug` would print the
/// wrapper's name and its window -- a cosmetic but real change to what a
/// downstream `println!("{:?}", value)` shows, for a type whose whole purpose
/// is to be invisible.
impl<V: Teardown + core::fmt::Debug> core::fmt::Debug for ArrayOf<V> {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&**self, f)
    }
}

impl<V: Teardown> Deref for ArrayOf<V> {
    type Target = [V];

    #[inline]
    #[allow(unsafe_code)] // the window's bounds check, on every array read (#6659)
    fn deref(&self) -> &[V] {
        let start = self.start as usize;
        let len = self.len as usize;
        // SAFETY: `start + len <= inner.len()` is the window's invariant
        // (see `len`): every change to the storage's length restores it
        // before the window can be read again.
        unsafe { self.inner.as_slice().get_unchecked(start..start + len) }
    }
}

/// The copy-on-write point for a write that keeps the length: a shared
/// array's window (and only the window) is copied here, once, before the
/// caller's write reaches it; a unique one is written in place, window and
/// all. `V: Clone` is what the copy needs and is the only bound the sharing
/// adds anywhere.
impl<V: Teardown + Clone> DerefMut for ArrayOf<V> {
    #[inline]
    #[allow(unsafe_code)] // as `Deref`'s
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn deref_mut(&mut self) -> &mut [V] {
        self.own_storage();
        clear_source_opt(&mut self.src);
        let (start, len) = (self.start as usize, self.len as usize);
        let vec = self
            .inner
            .get_mut()
            .expect("own_storage leaves this handle unique")
            .into_mut_slice();
        // SAFETY: as `Deref`'s.
        unsafe { vec.get_unchecked_mut(start..start + len) }
    }
}

impl<V: Teardown> From<Vec<V>> for ArrayOf<V> {
    #[inline]
    fn from(inner: Vec<V>) -> Self {
        Self::from_block(array_block::Block::from_vec(inner))
    }
}

impl<V: Teardown + Clone> From<ArrayOf<V>> for Vec<V> {
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn from(wrapper: ArrayOf<V>) -> Self {
        wrapper.into_vec()
    }
}

/// Dropping a unique array more than `drop_depth`'s limit of container
/// drops deep tears the rest of the subtree down iteratively without
/// allocating (#5782, #8129), so a value millions of levels deep drops in
/// bounded native stack and zero extra heap; a shallower one drops its
/// elements through the ordinary drop glue, inside one level of the count.
/// During iterative teardown each element is popped in place: a handle that
/// was one of several on the same child is released first, which leaves the
/// next as the last holder, so a diamond-shaped value (`[S, S]` per level)
/// is torn down as well.
///
/// Within the limit the level wraps the release of the `Rc` itself, so the
/// elements are dropped by the block's `drop_slow` -- the one out-of-line call per
/// array that drop glue made before #5782 -- and no loop over them is
/// inlined into `OwnedValue`'s drop glue. Clearing the `Vec` here instead
/// (#5815) inlined that loop, which made the glue save 10 registers on every
/// drop, scalars included, and left `drop_slow` as a second call (#5868).
impl<V: Teardown> Drop for ArrayOf<V> {
    #[inline]
    #[allow(unsafe_code)] // releases the `ManuallyDrop` fields, once (#5868)
    fn drop(&mut self) {
        clear_source_opt(&mut self.src);
        // Releasing the last handle (no `Weak` is ever made) drops the
        // elements: the only release that can recurse.
        if V::ITERATIVE && self.inner.strong_count() == 1 && !self.inner.is_empty() {
            #[cfg(feature = "std")]
            {
                if let Some(_level) = drop_depth::enter() {
                    // SAFETY: the field is not used again: `drop` returns
                    // here, and nothing else releases it.
                    unsafe { ManuallyDrop::drop(&mut self.inner) };
                    return;
                }
                self.tear_down_cold();
            }
            #[cfg(not(feature = "std"))]
            if self.inner.as_slice().iter().any(V::is_nonempty_container) {
                self.tear_down_cold();
            }
        }
        // SAFETY: as above; the one release on every path that did not
        // return early (a shared or empty array, one torn down past the
        // limit, or an element type without the teardown).
        unsafe { ManuallyDrop::drop(&mut self.inner) };
    }
}

#[cfg(feature = "std")]
pub(crate) mod drop_depth {
    //! How many container drops are running on this thread's stack, so that
    //! a drop recurses through the ordinary drop glue while the value is
    //! shallow and takes the rest of a deep one apart iteratively in place
    //! (#5782, #8129).
    //!
    //! A container drop that is still within [`LIMIT`] levels releases its
    //! storage, and so its children, inside a level of this count, and pays
    //! nothing per child; only a drop past it reaches
    //! [`tear_down_value`](super::tear_down_value).
    //! Scanning every unique container's children for a container instead
    //! (and tearing down iteratively whenever one turned up) cost +2% to
    //! +11% wall-clock on a 7950X; this costs two thread-local accesses per
    //! unique container. `no_std` has no `thread_local!`, so there every
    //! unique container still scans.
    //!
    //! The limit keeps a drop's native stack small. Since #5868 a level is
    //! the drop glue's frame plus `Rc::drop_slow`'s (and, for an object,
    //! `ObjectMapOf::drop`'s and the entry's), about 112 bytes per array
    //! level and 210 per object level in an M4 Pro release build, read off
    //! the frame sizes, so at most about 54 KB.

    use std::cell::Cell;

    /// Container drops one thread may nest before the rest is iterative.
    pub(crate) const LIMIT: u32 = 256;

    std::thread_local! {
        static DEPTH: Cell<u32> = const { Cell::new(0) };
    }

    /// One level of the count, given back when it drops.
    pub(crate) struct Level(u32);

    impl Drop for Level {
        #[inline]
        fn drop(&mut self) {
            DEPTH.with(|depth| depth.set(self.0));
        }
    }

    /// One more level, or `None` once [`LIMIT`] are already running.
    #[inline]
    pub(crate) fn enter() -> Option<Level> {
        DEPTH.with(|depth| {
            let current = depth.get();
            (current < LIMIT).then(|| {
                depth.set(current + 1);
                Level(current)
            })
        })
    }

    /// The levels running now.
    #[cfg(test)]
    pub(crate) fn current() -> u32 {
        DEPTH.with(Cell::get)
    }
}

impl<V: Teardown> ArrayOf<V> {
    /// The teardown of a unique array past the depth limit (or, without
    /// `std`, one that has a container element), out of line so a shallow
    /// drop does not carry it.
    #[cold]
    #[inline(never)]
    fn tear_down_cold(&mut self) {
        if let Some((mut vec, start, len, _)) = self.unique_parts() {
            *start = 0;
            *len = 0;
            while let Some(child) = vec.pop() {
                if child.is_unique_container() {
                    tear_down_value(child);
                }
            }
        }
    }
}

/// Take apart `current` and every unique container reachable from it without
/// recursing and without allocating a heap worklist (#5782, #8129).
///
/// Uses intrusive parent pointers (Schorr-Waite): whenever a container has
/// more than one unique container child left, the previous `parent` is stored
/// in the slot just vacated by popping the next child (which already has
/// capacity, so nothing allocates). When a container has only one unique
/// container child left, it is dropped immediately and teardown tail-calls
/// into that child. Out of line: only a drop past the depth limit reaches it
/// (without `std`, a value that holds a unique container), so a shallow drop
/// stays small.
#[cold]
#[inline(never)]
pub(crate) fn tear_down_value<V: Teardown>(mut current: V) {
    let mut parent: Option<V> = None;
    let mut parent_depth: usize = 0;
    loop {
        match current.teardown_step(&mut parent) {
            TeardownStep::Descend(child) => {
                parent = Some(current);
                parent_depth += 1;
                current = child;
            }
            TeardownStep::Tail(child) => {
                current = child;
            }
            TeardownStep::Done => {
                let Some(mut up) = parent.take() else {
                    break;
                };
                parent_depth -= 1;
                if parent_depth > 0 {
                    parent = up.teardown_pop_parent();
                }
                current = up;
            }
        }
    }
}

/// An array compares equal to the bare `Vec` it wraps, in both directions,
/// so `assert_eq!(items, vec![..])` keeps reading as it did when
/// `OwnedValue::Array` held a `Vec` -- the same transparency the `Deref`
/// gives reads.
impl<V: Teardown + PartialEq> PartialEq<Vec<V>> for ArrayOf<V> {
    #[inline]
    fn eq(&self, other: &Vec<V>) -> bool {
        **self == **other
    }
}

impl<V: Teardown + PartialEq> PartialEq<ArrayOf<V>> for Vec<V> {
    #[inline]
    fn eq(&self, other: &ArrayOf<V>) -> bool {
        **self == **other
    }
}

impl<V: Teardown> FromIterator<V> for ArrayOf<V> {
    #[inline]
    fn from_iter<I: IntoIterator<Item = V>>(iter: I) -> Self {
        let iter = iter.into_iter();
        match iter.size_hint() {
            // A known length is built in its block directly.
            (lower, Some(upper)) if lower == upper => {
                let mut block = array_block::Block::with_capacity(lower);
                block
                    .get_mut()
                    .expect("a new block has one handle")
                    .extend(iter);
                Self::from_block(block)
            }
            _ => Self::from(Vec::from_iter(iter)),
        }
    }
}

impl<V: Teardown + Clone> Extend<V> for ArrayOf<V> {
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn extend<I: IntoIterator<Item = V>>(&mut self, iter: I) {
        // An append keeps the window's offset (`jvp_array_write` on an
        // unshared view): a loop that peels the front and pushes the back
        // never compacts the head, which `make_vec` would on every round.
        self.own_storage();
        let Self {
            inner,
            start,
            len,
            src,
        } = self;
        clear_source_opt(src);
        let mut vec = inner
            .get_mut()
            .expect("own_storage leaves this handle unique");
        let (offset, kept) = (*start as usize, *len as usize);
        // Zeroed while the tail past the window is dropped and while `iter`
        // runs (see `len`'s invariant); `offset <= vec.len()` throughout.
        *len = 0;
        vec.truncate(offset + kept);
        vec.extend(iter);
        *len = checked_array_u32(vec.len() - offset);
    }
}

/// By-value iteration over an [`ArrayOf`]; see [`ObjectMapIntoIter`].
pub struct ArrayIntoIter<V>(ArrayIntoIterRepr<V>);

enum ArrayIntoIterRepr<V> {
    /// This handle owned the array outright: the elements move out.
    Owned(array_block::BlockIntoIter<V>),
    /// Another handle still shares the array; the elements in `next..end`
    /// are cloned out, from either end.
    Shared {
        /// The array every remaining element is cloned from.
        block: array_block::Block<V>,
        /// Index of the next element from the front.
        next: usize,
        /// One past the next element from the back.
        end: usize,
    },
}

impl<V: Clone> Iterator for ArrayIntoIter<V> {
    type Item = V;

    #[inline]
    fn next(&mut self) -> Option<V> {
        match &mut self.0 {
            ArrayIntoIterRepr::Owned(iter) => iter.next(),
            ArrayIntoIterRepr::Shared { block, next, end } => {
                if next >= end {
                    return None;
                }
                let v = block.as_slice().get(*next)?;
                *next += 1;
                Some(v.clone())
            }
        }
    }

    #[inline]
    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            ArrayIntoIterRepr::Owned(iter) => iter.size_hint(),
            ArrayIntoIterRepr::Shared { next, end, .. } => {
                let n = end - next;
                (n, Some(n))
            }
        }
    }
}

impl<V: Clone> DoubleEndedIterator for ArrayIntoIter<V> {
    #[inline]
    fn next_back(&mut self) -> Option<V> {
        match &mut self.0 {
            ArrayIntoIterRepr::Owned(iter) => iter.next_back(),
            ArrayIntoIterRepr::Shared { block, next, end } => {
                if next >= end {
                    return None;
                }
                *end -= 1;
                block.as_slice().get(*end).cloned()
            }
        }
    }
}

impl<V: Clone> ExactSizeIterator for ArrayIntoIter<V> {}

impl<V: Teardown + Clone> IntoIterator for ArrayOf<V> {
    type Item = V;
    type IntoIter = ArrayIntoIter<V>;

    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn into_iter(self) -> Self::IntoIter {
        let (block, window) = self.into_block();
        ArrayIntoIter(
            match array_block::BlockIntoIter::new(block, window.clone()) {
                Ok(iter) => ArrayIntoIterRepr::Owned(iter),
                Err(block) => {
                    note_forced_copy!(ArrayUnwrap);
                    ArrayIntoIterRepr::Shared {
                        block,
                        next: window.start,
                        end: window.end,
                    }
                }
            },
        )
    }
}

impl<'a, V: Teardown> IntoIterator for &'a ArrayOf<V> {
    type Item = &'a V;
    type IntoIter = core::slice::Iter<'a, V>;

    #[inline]
    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

impl<'a, V: Teardown + Clone> IntoIterator for &'a mut ArrayOf<V> {
    type Item = &'a mut V;
    type IntoIter = core::slice::IterMut<'a, V>;

    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn into_iter(self) -> Self::IntoIter {
        (**self).iter_mut()
    }
}

/// Report a copy that a promoted scalar (#3191) forced, attributed to the
/// wrapper method's caller -- [`note_forced_copy`]'s twin for the scalar
/// wrappers.
macro_rules! note_scalar_copy {
    ($kind:ident) => {
        #[cfg(any(test, feature = "share-stats"))]
        super::share_stats::forced(super::share_stats::Kind::$kind);
    };
}

/// The backing store for [`OwnedValue::String`]: inline, or refcounted once
/// a bind has promoted it (#3191).
///
/// This is the promote-on-bind replacement for ADR-0024's rejected option D.
///
/// jq's `jv_identical` is pointer equality for every allocated `jv`,
/// strings included, and the embed table (#2889) and the resolver's
/// storage clause (#3177) read that identity: `. as $x | {k:.} | .k |
/// path($x)` on `"s"` answers `[]` in jq because both handles are the same
/// `jv`. Identity is only ever asked of a value some `$x` holds, and a
/// scalar only reaches a `$x` through a bind, so only a *bound* string
/// needs shared storage: `promote`, called from the bind
/// site, moves it behind an `Rc`; every clone after that is a pointer bump
/// and [`ptr_eq`](Self::ptr_eq) reports the identity. A string nothing
/// binds stays inline and costs exactly what it did before -- no header,
/// no extra allocation -- and so does one bound in a program that reads no
/// variable in path position, where nothing could ask its identity (the
/// bind site checks that once per program). Option D refcounted *every*
/// string and paid +8% to +50% peak RSS for it (ADR-0024's "Option D
/// result").
///
/// `jq` mode also promotes every named string argument (`--arg`, `--rawfile`, a string
/// `--argjson`) once, up front and without that check, so a `$s` read, a `def` parameter and
/// a `$ARGS` entry take a refcount (#5713). Only a top-level string is promoted; a string
/// inside a `--slurpfile` or `--argjson` container, a data module's binding, and `succinctly
/// yq`'s named strings keep their copies.
///
/// `Owned(String) | Shared(Rc<String>)` is 24 bytes, the size of the bare
/// `String` it replaces: the tag lives in `String`'s capacity niche, so
/// `OwnedValue` stays 32 (pinned below).
///
/// A write through a shared handle ([`DerefMut`]) copies once and leaves
/// the handle `Owned` again: the written string is fresh storage in jq too
/// (`. + ""` is a new `jv`). A write through a *unique* shared handle takes
/// the `String` back out of its `Rc` without copying, so a string-building
/// fold stays linear.
///
/// Same transparency contract as [`ArrayOf`]/[`ObjectMapOf`]: [`Deref`] to
/// the `String`, [`From`] for everything a `String` is built from, a `Debug`
/// that prints the bare string, and equality against `str`/`String` in both
/// directions. Only *construction* from a bare `String` needs `.into()`
/// (or [`OwnedValue::string`]), and moving the `String` back out is
/// [`into_string`](Self::into_string).
/// Maximum byte length stored inline inside [`SharableString`] without heap allocation.
///
/// 23 bytes on 64-bit platforms (11 bytes on 32-bit) fits inside `String`'s 24-byte footprint
/// alongside a 1-byte discriminant, keeping `size_of::<SharableString>() == size_of::<String>()`
/// and `size_of::<OwnedValue>() == 32`.
const INLINE_STRING_CAP: usize = core::mem::size_of::<usize>() * 3 - 1;

/// Discriminant byte for promoted single-allocation refcounted storage (`Rc<str>`), used when
/// promoting inline strings (`<= INLINE_STRING_CAP` bytes).
const TAG_SHARED: u8 = 0x80;

/// Discriminant byte for promoted growable refcounted storage (`Rc<String>`), used when
/// promoting heap-backed strings so `promote()` moves the `String` in O(1) without copying its
/// bytes and `into_string()` / `with_mut_string()` reclaims the buffer and spare capacity in O(1)
/// via `Rc::try_unwrap` whenever uniquely owned.
const TAG_SHARED_BUF: u8 = 0x81;

/// Base discriminant byte for inline SSO storage; the inline length is `tag - TAG_INLINE_BASE`.
const TAG_INLINE_BASE: u8 = 0xC0;

/// Word value placing [`TAG_SHARED`] in the discriminant byte (the MSB of the `cap` word).
const TAG_SHARED_WORD: usize = (TAG_SHARED as usize) << (usize::BITS - 8);

/// Word value placing [`TAG_SHARED_BUF`] in the discriminant byte (the MSB of the `cap` word).
const TAG_SHARED_BUF_WORD: usize = (TAG_SHARED_BUF as usize) << (usize::BITS - 8);

#[cfg(target_endian = "little")]
#[repr(C)]
#[derive(Clone, Copy)]
struct HeapStringParts {
    ptr: *mut u8,
    len: usize,
    /// Allocation capacity (`0 < cap <= isize::MAX`), so its MSB (the last byte on little-endian)
    /// is strictly `< TAG_SHARED` (`0x80`).
    cap: usize,
}

#[cfg(target_endian = "big")]
#[repr(C)]
#[derive(Clone, Copy)]
struct HeapStringParts {
    /// Allocation capacity (`0 < cap <= isize::MAX`), so its MSB (byte 0 on big-endian) is
    /// strictly `< TAG_SHARED` (`0x80`).
    cap: usize,
    ptr: *mut u8,
    len: usize,
}

#[cfg(target_endian = "little")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SharedStringParts {
    /// Data pointer from `Rc::<str>::into_raw`, at the exact same offset as `HeapStringParts::ptr`.
    ptr: *const u8,
    /// Byte length of the `Rc<str>` slice, at the exact same offset as `HeapStringParts::len`.
    len: usize,
    tag_word: usize,
}

#[cfg(target_endian = "big")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SharedStringParts {
    tag_word: usize,
    /// Data pointer from `Rc::<str>::into_raw`, at the exact same offset as `HeapStringParts::ptr`.
    ptr: *const u8,
    /// Byte length of the `Rc<str>` slice, at the exact same offset as `HeapStringParts::len`.
    len: usize,
}

impl SharedStringParts {
    #[inline]
    const fn raw_str(self) -> *const str {
        core::ptr::slice_from_raw_parts(self.ptr, self.len) as *const str
    }
}

#[cfg(target_endian = "little")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SharedBufParts {
    /// Raw pointer from `Rc::<String>::into_raw`.
    ptr: *const String,
    _pad: usize,
    tag_word: usize,
}

#[cfg(target_endian = "big")]
#[repr(C)]
#[derive(Clone, Copy)]
struct SharedBufParts {
    tag_word: usize,
    /// Raw pointer from `Rc::<String>::into_raw`.
    ptr: *const String,
    _pad: usize,
}

#[cfg(target_endian = "little")]
#[repr(C)]
#[derive(Clone, Copy)]
struct InlineStringParts {
    buf: [u8; INLINE_STRING_CAP],
    tag: u8,
}

#[cfg(target_endian = "big")]
#[repr(C)]
#[derive(Clone, Copy)]
struct InlineStringParts {
    tag: u8,
    buf: [u8; INLINE_STRING_CAP],
}

#[repr(C)]
#[derive(Clone, Copy)]
union SharableStringRepr {
    heap: HeapStringParts,
    shared: SharedStringParts,
    shared_buf: SharedBufParts,
    inline: InlineStringParts,
}

const _: () = {
    assert!(core::mem::size_of::<SharableStringRepr>() == core::mem::size_of::<String>());
    assert!(core::mem::size_of::<HeapStringParts>() == core::mem::size_of::<InlineStringParts>());
    assert!(core::mem::size_of::<SharedStringParts>() == core::mem::size_of::<InlineStringParts>());
    assert!(core::mem::size_of::<SharedBufParts>() == core::mem::size_of::<InlineStringParts>());
    assert!((TAG_INLINE_BASE as usize) + INLINE_STRING_CAP <= u8::MAX as usize);
};

/// The backing store for [`OwnedValue::String`]: inline SSO, growable heap `String`, or
/// refcounted storage (`Rc<str>` / `Rc<String>`) once promoted (#3191).
///
/// Short strings (`<= 23` bytes on 64-bit) live inline with zero heap allocation, zero drop cost,
/// and trivial 24-byte clones; promoting one moves it into a single-allocation `Rc<str>` whose
/// `(ptr, len)` sits at the same offsets as `HeapStringParts`. Longer strings stay in a growable
/// heap buffer (`Heap`) with O(1) zero-copy conversion to/from `String`; promoting one moves the
/// `String` into `Rc<String>` in O(1) without copying its bytes, so mutating a uniquely-owned
/// promoted string via `with_mut_string` / `push_str` appends in place via `Rc::get_mut` (keeping
/// `TAG_SHARED_BUF` so repeated `push_str` + `promote`/`Dup` cycles do zero `Rc` allocations) and
/// `into_string` reclaims its buffer and spare capacity in O(1). [`ptr_eq`](Self::ptr_eq) reports
/// `jv_identical` identity.
///
/// Verify unsafe provenance invariants under Miri (both Stacked Borrows and Tree Borrows):
/// `cargo +nightly miri test --lib sharable_string` and
/// `MIRIFLAGS="-Zmiri-tree-borrows" cargo +nightly miri test --lib sharable_string`.
pub struct SharableString {
    repr: SharableStringRepr,
}

impl SharableString {
    /// An empty string (inline, zero allocation).
    #[inline]
    pub const fn new() -> Self {
        Self {
            repr: SharableStringRepr {
                inline: InlineStringParts {
                    buf: [0; INLINE_STRING_CAP],
                    tag: TAG_INLINE_BASE,
                },
            },
        }
    }

    /// Construct an inline string at compile time. Panics at compile time if `s.len()` exceeds
    /// [`INLINE_STRING_CAP`].
    #[inline]
    pub(crate) const fn from_inline_const(s: &str) -> Self {
        let bytes = s.as_bytes();
        assert!(bytes.len() <= INLINE_STRING_CAP);
        let mut buf = [0u8; INLINE_STRING_CAP];
        let mut i = 0;
        while i < bytes.len() {
            buf[i] = bytes[i];
            i += 1;
        }
        Self {
            repr: SharableStringRepr {
                inline: InlineStringParts {
                    buf,
                    tag: TAG_INLINE_BASE + bytes.len() as u8,
                },
            },
        }
    }

    #[inline]
    #[allow(unsafe_code)] // `inline.tag` overlaps the always-initialized discriminant byte in every union arm
    fn tag(&self) -> u8 {
        // SAFETY: Every union variant initializes the discriminant byte (`cap`'s MSB < 0x80,
        // `tag_word`'s MSB == 0x80 or 0x81, or `inline.tag` >= 0xC0).
        unsafe { self.repr.inline.tag }
    }

    #[inline]
    #[allow(unsafe_code)] // tiered fixed-width copies within `INLINE_STRING_CAP` avoid out-of-line libc memcpy
    fn from_inline_str(s: &str) -> Self {
        let bytes = s.as_bytes();
        let len = bytes.len();
        debug_assert!(len <= INLINE_STRING_CAP);
        let mut buf = [0u8; INLINE_STRING_CAP];
        let src = bytes.as_ptr();
        let dst = buf.as_mut_ptr();
        // SAFETY: `len <= INLINE_STRING_CAP` guarantees all offsets stay within `bytes` and `buf`,
        // and overlapping fixed-width copies cover `[0..len)` without invoking libc `memcpy`.
        unsafe {
            if len >= 8 {
                if INLINE_STRING_CAP >= 16 && len >= 16 {
                    core::ptr::copy_nonoverlapping(src, dst, 8);
                    core::ptr::copy_nonoverlapping(src.add(8), dst.add(8), 8);
                    core::ptr::copy_nonoverlapping(src.add(len - 8), dst.add(len - 8), 8);
                } else {
                    core::ptr::copy_nonoverlapping(src, dst, 8);
                    core::ptr::copy_nonoverlapping(src.add(len - 8), dst.add(len - 8), 8);
                }
            } else if len >= 4 {
                core::ptr::copy_nonoverlapping(src, dst, 4);
                core::ptr::copy_nonoverlapping(src.add(len - 4), dst.add(len - 4), 4);
            } else if len >= 2 {
                core::ptr::copy_nonoverlapping(src, dst, 2);
                core::ptr::copy_nonoverlapping(src.add(len - 2), dst.add(len - 2), 2);
            } else if len == 1 {
                *dst = *src;
            }
        }
        Self {
            repr: SharableStringRepr {
                inline: InlineStringParts {
                    buf,
                    tag: TAG_INLINE_BASE + len as u8,
                },
            },
        }
    }

    #[inline]
    #[allow(unsafe_code)] // steals ownership of a non-empty `String`'s allocation into `HeapStringParts`
    fn from_heap_string(s: String) -> Self {
        if s.capacity() == 0 {
            return Self::new();
        }
        // Convert through `Vec<u8>` before calling `as_mut_ptr()`: `String::as_mut_ptr()`
        // derefs through `&mut str`, narrowing Stacked Borrows provenance to `[0..len)` and
        // making later writes into spare capacity `[len..cap)` UB under Miri.
        let mut md = core::mem::ManuallyDrop::new(s.into_bytes());
        let len = md.len();
        let cap = md.capacity();
        // Read `len` and `cap` before `as_mut_ptr` so the mutable pointer remains valid under
        // Stacked Borrows when reclaimed by `String::from_raw_parts`.
        let ptr = md.as_mut_ptr();
        debug_assert!((cap >> (usize::BITS - 8)) < TAG_SHARED as usize);
        // SAFETY: `cap > 0` guarantees `ptr` is non-null, and `cap <= isize::MAX` guarantees its
        // MSB is `< TAG_SHARED`.
        Self {
            repr: SharableStringRepr {
                heap: HeapStringParts { ptr, len, cap },
            },
        }
    }

    #[inline(never)]
    fn from_str_heap(s: &str) -> Self {
        Self::from_heap_string(String::from(s))
    }

    #[inline(never)]
    #[allow(unsafe_code)] // clones a heap-backed (`Heap`, `Shared`, or `SharedBuf`) `SharableString`
    fn clone_heap(&self) -> Self {
        let tag = self.tag();
        if tag < TAG_SHARED {
            Self::from(self.as_str())
        } else if tag == TAG_SHARED {
            // SAFETY: `tag == TAG_SHARED` guarantees `self.repr.shared` came from
            // `Rc::<str>::into_raw` and has strong count >= 1 while `self` is live.
            unsafe {
                alloc::rc::Rc::increment_strong_count(self.repr.shared.raw_str());
            }
            Self { repr: self.repr }
        } else {
            // SAFETY: `tag == TAG_SHARED_BUF` guarantees `self.repr.shared_buf.ptr` came from
            // `Rc::<String>::into_raw` and has strong count >= 1 while `self` is live.
            unsafe {
                alloc::rc::Rc::increment_strong_count(self.repr.shared_buf.ptr);
            }
            Self { repr: self.repr }
        }
    }

    #[inline(never)]
    #[allow(unsafe_code)] // releases the heap allocation owned by `Heap`, `Shared`, or `SharedBuf`
    fn drop_heap(&mut self) {
        let tag = self.tag();
        if tag < TAG_SHARED {
            // SAFETY: `tag < TAG_SHARED` guarantees `self.repr.heap` holds live `String` raw
            // parts uniquely owned by `self`.
            unsafe {
                let h = self.repr.heap;
                drop(String::from_raw_parts(h.ptr, h.len, h.cap));
            }
        } else if tag == TAG_SHARED {
            // SAFETY: `tag == TAG_SHARED` guarantees `self.repr.shared` came from
            // `Rc::<str>::into_raw`.
            unsafe {
                drop(alloc::rc::Rc::from_raw(self.repr.shared.raw_str()));
            }
        } else {
            // SAFETY: `tag == TAG_SHARED_BUF` guarantees `self.repr.shared_buf.ptr` came from
            // `Rc::<String>::into_raw`.
            unsafe {
                drop(alloc::rc::Rc::from_raw(self.repr.shared_buf.ptr));
            }
        }
    }

    /// Move the string behind a refcount, so every later clone shares it
    /// and [`ptr_eq`](Self::ptr_eq) can report the identity (#3191). A
    /// no-op when it is already shared.
    #[inline]
    #[allow(unsafe_code)] // steals `HeapStringParts` into `Rc<String>` in O(1) without copying bytes
    pub fn promote(&mut self) {
        let tag = self.tag();
        if tag == TAG_SHARED || tag == TAG_SHARED_BUF {
            return;
        }
        if tag >= TAG_INLINE_BASE {
            let rc: alloc::rc::Rc<str> = alloc::rc::Rc::from(self.as_str());
            let len = rc.len();
            let raw = alloc::rc::Rc::into_raw(rc);
            *self = Self {
                repr: SharableStringRepr {
                    shared: SharedStringParts {
                        ptr: raw.cast::<u8>(),
                        len,
                        tag_word: TAG_SHARED_WORD,
                    },
                },
            };
        } else {
            // Move the existing `String` buffer into `Rc<String>` in O(1) (no byte copy,
            // preserving spare capacity for later `into_string` / `push_str` when uniquely owned).
            let prev = core::mem::ManuallyDrop::new(core::mem::take(self));
            // SAFETY: `tag < TAG_SHARED` guarantees `prev.repr.heap` holds live `String` raw
            // parts uniquely owned by `prev`, and `ManuallyDrop` suppresses `Drop` on `prev`.
            let s = unsafe {
                let h = prev.repr.heap;
                String::from_raw_parts(h.ptr, h.len, h.cap)
            };
            let raw = alloc::rc::Rc::into_raw(alloc::rc::Rc::new(s));
            *self = Self {
                repr: SharableStringRepr {
                    shared_buf: SharedBufParts {
                        ptr: raw,
                        _pad: 0,
                        tag_word: TAG_SHARED_BUF_WORD,
                    },
                },
            };
        }
    }

    /// Whether `self` and `other` are two handles on the *same* promoted
    /// storage -- jq's `jv_identical` for strings (#3191). `false` whenever
    /// either side is unpromoted: an unpromoted string was never bound, so no
    /// `$x` can be asking about it. Sound as an identity test for the reason
    /// [`ArrayOf::ptr_eq`] gives: a write through either handle copies
    /// first and un-shares it, so while this is `true` neither has been
    /// written through since they were split.
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        matches!((self.shared_id(), other.shared_id()), (Some(a), Some(b)) if a == b)
    }

    /// Unique identity key for a promoted string's `Rc` allocation (`TAG_SHARED` or
    /// `TAG_SHARED_BUF`), or `None` for inline or owned heap storage. Both variants offset
    /// `Rc::into_raw` by the `RcInner` header, so two live promoted strings never collide
    /// even when empty.
    #[inline]
    #[allow(unsafe_code)] // reads `repr.shared` / `repr.shared_buf` after verifying the tag
    pub(crate) fn shared_id(&self) -> Option<usize> {
        let tag = self.tag();
        if tag == TAG_SHARED {
            // SAFETY: `tag == TAG_SHARED` guarantees `repr.shared.ptr` came from `Rc::<str>::into_raw`.
            Some(unsafe { self.repr.shared.ptr } as usize)
        } else if tag == TAG_SHARED_BUF {
            // SAFETY: `tag == TAG_SHARED_BUF` guarantees `repr.shared_buf.ptr` came from `Rc::<String>::into_raw`.
            Some(unsafe { self.repr.shared_buf.ptr } as usize)
        } else {
            None
        }
    }

    /// Whether this handle is on promoted, refcounted storage.
    #[inline]
    pub fn is_shared(&self) -> bool {
        matches!(self.tag(), TAG_SHARED | TAG_SHARED_BUF)
    }

    /// Whether another handle currently shares this storage, i.e. whether
    /// the next write through this handle will copy the string. `false` for
    /// an inline/owned string and for the last handle on promoted storage.
    #[inline]
    pub fn is_aliased(&self) -> bool {
        self.strong_count().is_some_and(|c| c > 1)
    }

    /// Reference count of a promoted string (`TAG_SHARED` or `TAG_SHARED_BUF`), or `None` for
    /// inline or owned heap storage.
    #[inline]
    #[allow(unsafe_code)] // inspects `Rc::strong_count` without consuming the `Rc`
    pub(crate) fn strong_count(&self) -> Option<usize> {
        let tag = self.tag();
        if tag == TAG_SHARED {
            // SAFETY: `tag == TAG_SHARED` guarantees `repr.shared` came from `Rc::<str>::into_raw`;
            // wrapping in `ManuallyDrop` ensures the refcount is not decremented.
            let rc = core::mem::ManuallyDrop::new(unsafe {
                alloc::rc::Rc::from_raw(self.repr.shared.raw_str())
            });
            Some(alloc::rc::Rc::strong_count(&rc))
        } else if tag == TAG_SHARED_BUF {
            // SAFETY: `tag == TAG_SHARED_BUF` guarantees `repr.shared_buf.ptr` came from
            // `Rc::<String>::into_raw`; wrapping in `ManuallyDrop` leaves the refcount unchanged.
            let rc = core::mem::ManuallyDrop::new(unsafe {
                alloc::rc::Rc::from_raw(self.repr.shared_buf.ptr)
            });
            Some(alloc::rc::Rc::strong_count(&rc))
        } else {
            None
        }
    }

    /// Consume the wrapper, yielding the `String` it wraps -- by move when
    /// it is heap-owned or uniquely-owned `Rc<String>`, by copy otherwise (recording a
    /// `StringCopy` when aliased).
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    #[allow(unsafe_code)] // takes ownership of heap or shared string parts while suppressing `Drop`
    pub fn into_string(self) -> String {
        let this = core::mem::ManuallyDrop::new(self);
        let tag = this.tag();
        if tag >= TAG_INLINE_BASE {
            String::from(this.as_str())
        } else if tag < TAG_SHARED {
            // SAFETY: `tag < TAG_SHARED` guarantees `this.repr.heap` holds valid `String` parts
            // and `ManuallyDrop` suppresses `Drop` on `self`.
            unsafe {
                let h = this.repr.heap;
                String::from_raw_parts(h.ptr, h.len, h.cap)
            }
        } else if tag == TAG_SHARED {
            // SAFETY: `tag == TAG_SHARED` guarantees `this.repr.shared` came from
            // `Rc::<str>::into_raw` and `ManuallyDrop` suppresses `Drop` on `self`.
            let rc = unsafe { alloc::rc::Rc::from_raw(this.repr.shared.raw_str()) };
            if alloc::rc::Rc::strong_count(&rc) > 1 {
                note_scalar_copy!(StringCopy);
            }
            String::from(&*rc)
        } else {
            // SAFETY: `tag == TAG_SHARED_BUF` guarantees `this.repr.shared_buf.ptr` came from
            // `Rc::<String>::into_raw` and `ManuallyDrop` suppresses `Drop` on `self`.
            let rc = unsafe { alloc::rc::Rc::from_raw(this.repr.shared_buf.ptr) };
            match alloc::rc::Rc::try_unwrap(rc) {
                Ok(s) => s,
                Err(rc) => {
                    note_scalar_copy!(StringCopy);
                    (*rc).clone()
                }
            }
        }
    }

    /// The string as a `&str`.
    #[inline]
    #[allow(unsafe_code)] // reads the active union arm selected by `self.tag()`
    pub fn as_str(&self) -> &str {
        let tag = self.tag();
        // SAFETY: `tag` uniquely identifies inline (`>= TAG_INLINE_BASE`), `SharedBuf`
        // (`== TAG_SHARED_BUF`), or `Heap`/`Shared` (`< TAG_SHARED` or `== TAG_SHARED`, both of
        // which store `(ptr, len)` at the exact same offsets); all constructors preserve valid
        // UTF-8.
        unsafe {
            if tag >= TAG_INLINE_BASE {
                let len = (tag - TAG_INLINE_BASE) as usize;
                core::str::from_utf8_unchecked(core::slice::from_raw_parts(
                    self.repr.inline.buf.as_ptr(),
                    len,
                ))
            } else if tag != TAG_SHARED_BUF {
                let s = self.repr.shared;
                core::str::from_utf8_unchecked(core::slice::from_raw_parts(s.ptr, s.len))
            } else {
                (*self.repr.shared_buf.ptr).as_str()
            }
        }
    }

    /// Mutate the string in place via a temporary `&mut String`, copying out (and recording a
    /// `StringCopy`) only when aliased, and preserving amortized heap growth.
    ///
    /// A uniquely-owned `TAG_SHARED_BUF` (`Rc<String>`) is mutated in place via `Rc::get_mut`
    /// while staying `TAG_SHARED_BUF`: no other handle references it, so `ptr_eq` identity cannot
    /// alias any pre-mutation handle, and keeping the `Rc<String>` box avoids freeing and
    /// reallocating it on every `push_str` + `promote` / `Dup` iteration (#8917).
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    #[allow(unsafe_code)] // in-place mutation of unique `TAG_SHARED_BUF` / `Heap` with unwind-safe restore
    pub fn with_mut_string<R>(&mut self, f: impl FnOnce(&mut String) -> R) -> R {
        let tag = self.tag();
        if tag == TAG_SHARED_BUF {
            struct PutBackRc<'a> {
                slot: &'a mut SharableString,
                rc: ManuallyDrop<alloc::rc::Rc<String>>,
            }
            impl Drop for PutBackRc<'_> {
                #[inline]
                #[allow(unsafe_code)] // restores fresh `Rc::into_raw` provenance into `slot`
                fn drop(&mut self) {
                    // SAFETY: `self.slot` keeps `TAG_SHARED_BUF` set and `self.rc` owns the
                    // `Rc<String>` taken from `self.slot.repr.shared_buf.ptr`; storing
                    // `Rc::into_raw` refreshes pointer provenance after `Rc::get_mut`.
                    unsafe {
                        let rc = ManuallyDrop::take(&mut self.rc);
                        self.slot.repr.shared_buf.ptr = alloc::rc::Rc::into_raw(rc);
                    }
                }
            }
            // SAFETY: `tag == TAG_SHARED_BUF` guarantees `self.repr.shared_buf.ptr` came from
            // `Rc::<String>::into_raw`. `PutBackRc` restores it on both normal return and unwind.
            let rc = unsafe { alloc::rc::Rc::from_raw(self.repr.shared_buf.ptr) };
            let mut guard = PutBackRc {
                slot: self,
                rc: ManuallyDrop::new(rc),
            };
            if let Some(unique) = alloc::rc::Rc::get_mut(&mut guard.rc) {
                return f(unique);
            }
            drop(guard);
        } else if tag < TAG_SHARED {
            struct PutBackHeap<'a> {
                slot: &'a mut SharableString,
                buf: ManuallyDrop<String>,
            }
            impl Drop for PutBackHeap<'_> {
                #[inline]
                #[allow(unsafe_code)] // writes updated `HeapStringParts` back without dropping old copy
                fn drop(&mut self) {
                    // SAFETY: Ownership of the original `HeapStringParts` was moved into `self.buf`;
                    // `core::ptr::write` overwrites the moved-out slot without running `Drop` on it.
                    unsafe {
                        let s = ManuallyDrop::take(&mut self.buf);
                        core::ptr::write(self.slot, SharableString::from_heap_string(s));
                    }
                }
            }
            // SAFETY: `tag < TAG_SHARED` guarantees `self.repr.heap` holds live `String` raw
            // parts uniquely owned by `self`. `PutBackHeap` writes the updated `String` back on
            // both normal return and unwind.
            let s = unsafe {
                let h = self.repr.heap;
                String::from_raw_parts(h.ptr, h.len, h.cap)
            };
            let mut guard = PutBackHeap {
                slot: self,
                buf: ManuallyDrop::new(s),
            };
            return f(&mut guard.buf);
        }
        self.with_mut_string_slow(f)
    }

    #[cold]
    #[inline(never)]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn with_mut_string_slow<R>(&mut self, f: impl FnOnce(&mut String) -> R) -> R {
        let mut s = core::mem::take(self).into_string();
        let out = f(&mut s);
        *self = Self::from_heap_string(s);
        out
    }

    /// Append a `char`, staying inline with zero allocation whenever the result fits in
    /// inline capacity (`<= 23` bytes on 64-bit).
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    #[allow(unsafe_code)] // writes UTF-8 bytes into `repr.inline.buf` when active and in bounds
    pub fn push(&mut self, ch: char) {
        let tag = self.tag();
        if tag >= TAG_INLINE_BASE {
            let len = (tag - TAG_INLINE_BASE) as usize;
            let add = ch.len_utf8();
            if len + add <= INLINE_STRING_CAP {
                // SAFETY: `tag >= TAG_INLINE_BASE` guarantees `repr.inline` is active and
                // `len + add <= INLINE_STRING_CAP` keeps the write in bounds.
                unsafe {
                    ch.encode_utf8(&mut self.repr.inline.buf[len..len + add]);
                    self.repr.inline.tag = TAG_INLINE_BASE + (len + add) as u8;
                }
                return;
            }
        }
        self.with_mut_string(|s| s.push(ch));
    }

    /// Append a `&str`, staying inline with zero allocation whenever the result fits in
    /// inline capacity (`<= 23` bytes on 64-bit).
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    #[allow(unsafe_code)] // writes UTF-8 bytes into `repr.inline.buf` when active and in bounds
    pub fn push_str(&mut self, other: &str) {
        let tag = self.tag();
        if tag == TAG_SHARED_BUF || tag < TAG_SHARED {
            self.with_mut_string(|s| s.push_str(other));
            return;
        }
        if tag >= TAG_INLINE_BASE {
            let len = (tag - TAG_INLINE_BASE) as usize;
            let add = other.len();
            if len + add <= INLINE_STRING_CAP {
                // SAFETY: `tag >= TAG_INLINE_BASE` guarantees `repr.inline` is active and
                // `len + add <= INLINE_STRING_CAP` keeps the copy in bounds.
                unsafe {
                    self.repr.inline.buf[len..len + add].copy_from_slice(other.as_bytes());
                    self.repr.inline.tag = TAG_INLINE_BASE + (len + add) as u8;
                }
                return;
            }
        }
        self.with_mut_string_slow(|s| s.push_str(other));
    }

    /// Truncate to length 0, un-sharing if promoted.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn clear(&mut self) {
        if self.tag() >= TAG_INLINE_BASE {
            *self = Self::new();
        } else {
            self.with_mut_string(String::clear);
        }
    }

    /// Reserve capacity for at least `additional` more bytes.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn reserve(&mut self, additional: usize) {
        let tag = self.tag();
        if tag >= TAG_INLINE_BASE {
            let len = (tag - TAG_INLINE_BASE) as usize;
            if len.saturating_add(additional) <= INLINE_STRING_CAP {
                return;
            }
        }
        self.with_mut_string(|s| s.reserve(additional));
    }

    /// Shorten the string to `new_len` bytes.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn truncate(&mut self, new_len: usize) {
        let tag = self.tag();
        if tag >= TAG_INLINE_BASE {
            let len = (tag - TAG_INLINE_BASE) as usize;
            if new_len < len {
                assert!(self.as_str().is_char_boundary(new_len));
                self.repr.inline.tag = TAG_INLINE_BASE + new_len as u8;
            }
            return;
        }
        self.with_mut_string(|s| s.truncate(new_len));
    }
}

impl Clone for SharableString {
    #[inline]
    fn clone(&self) -> Self {
        if self.tag() >= TAG_INLINE_BASE {
            Self { repr: self.repr }
        } else {
            self.clone_heap()
        }
    }
}

impl Drop for SharableString {
    #[inline]
    fn drop(&mut self) {
        if self.tag() < TAG_INLINE_BASE {
            self.drop_heap();
        }
    }
}

impl Default for SharableString {
    #[inline]
    fn default() -> Self {
        Self::new()
    }
}

impl PartialEq for SharableString {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        self.as_str() == other.as_str()
    }
}

impl Eq for SharableString {}

impl PartialOrd for SharableString {
    #[inline]
    fn partial_cmp(&self, other: &Self) -> Option<core::cmp::Ordering> {
        Some(self.cmp(other))
    }
}

impl Ord for SharableString {
    #[inline]
    fn cmp(&self, other: &Self) -> core::cmp::Ordering {
        self.as_str().cmp(other.as_str())
    }
}

impl core::hash::Hash for SharableString {
    #[inline]
    fn hash<H: core::hash::Hasher>(&self, state: &mut H) {
        self.as_str().hash(state);
    }
}

/// Transparent, so `{:?}` on an `OwnedValue::String` prints the bare string
/// exactly as it did before the wrapper existed (see [`ArrayOf`]'s `Debug`).
impl core::fmt::Debug for SharableString {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(self.as_str(), f)
    }
}

impl core::fmt::Display for SharableString {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(self.as_str(), f)
    }
}

impl Deref for SharableString {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        self.as_str()
    }
}

impl AsRef<str> for SharableString {
    #[inline]
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}

impl core::borrow::Borrow<str> for SharableString {
    #[inline]
    fn borrow(&self) -> &str {
        self.as_str()
    }
}

impl From<String> for SharableString {
    #[inline]
    fn from(inner: String) -> Self {
        Self::from_heap_string(inner)
    }
}

impl From<&str> for SharableString {
    #[inline]
    fn from(s: &str) -> Self {
        if s.len() <= INLINE_STRING_CAP {
            Self::from_inline_str(s)
        } else {
            Self::from_str_heap(s)
        }
    }
}

impl From<&String> for SharableString {
    #[inline]
    fn from(s: &String) -> Self {
        Self::from(s.as_str())
    }
}

impl From<Cow<'_, str>> for SharableString {
    #[inline]
    fn from(s: Cow<'_, str>) -> Self {
        match s {
            Cow::Borrowed(b) => Self::from(b),
            Cow::Owned(o) => Self::from(o),
        }
    }
}

impl From<Box<str>> for SharableString {
    #[inline]
    fn from(s: Box<str>) -> Self {
        if s.len() <= INLINE_STRING_CAP {
            Self::from_inline_str(&s)
        } else {
            Self::from(String::from(s))
        }
    }
}

impl From<char> for SharableString {
    #[inline]
    fn from(c: char) -> Self {
        let mut buf = [0u8; INLINE_STRING_CAP];
        let len = c.encode_utf8(&mut buf).len();
        Self {
            repr: SharableStringRepr {
                inline: InlineStringParts {
                    buf,
                    tag: TAG_INLINE_BASE + len as u8,
                },
            },
        }
    }
}

impl From<SharableString> for String {
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn from(s: SharableString) -> Self {
        s.into_string()
    }
}

impl PartialEq<str> for SharableString {
    #[inline]
    fn eq(&self, other: &str) -> bool {
        self.as_str() == other
    }
}

impl PartialEq<&str> for SharableString {
    #[inline]
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

impl PartialEq<String> for SharableString {
    #[inline]
    fn eq(&self, other: &String) -> bool {
        self.as_str() == other.as_str()
    }
}

impl PartialEq<SharableString> for str {
    #[inline]
    fn eq(&self, other: &SharableString) -> bool {
        self == other.as_str()
    }
}

impl PartialEq<SharableString> for &str {
    #[inline]
    fn eq(&self, other: &SharableString) -> bool {
        *self == other.as_str()
    }
}

impl PartialEq<SharableString> for String {
    #[inline]
    fn eq(&self, other: &SharableString) -> bool {
        self.as_str() == other.as_str()
    }
}

/// Maximum byte length stored inline inside [`SharableLiteral`] without heap allocation.
///
/// 14 bytes covers every integer up to 14 digits and the vast majority of JSON floats while
/// keeping `SharableLiteral` at 16 bytes (1 tag byte + 1 length byte + 14 payload bytes) and
/// `OwnedValue` at 32 bytes.
const INLINE_LITERAL_CAP: usize = 14;

/// A single-allocation thin pointer to an immutable UTF-8 string (`u32` length header
/// followed immediately by `len` UTF-8 bytes).
///
/// Keeping the heap-owned arm of [`SharableLiteral`] to one machine word (instead of
/// `Box<str>`'s two-word fat pointer) lets the inline arm occupy 15 bytes inside the same
/// 16-byte enum without paying a second heap allocation for literals longer than 14 bytes.
/// Using a 4-byte `u32` length header keeps 15..=20-byte spellings (17-digit floats and
/// 19/20-digit `i64`s) inside a 32-byte glibc chunk, matching `Box<str>`.
struct ThinBoxStr {
    ptr: core::ptr::NonNull<u32>,
}

// SAFETY: `ThinBoxStr` has unique ownership of its immutable heap buffer, identical to `Box<str>`.
#[allow(unsafe_code)]
unsafe impl Send for ThinBoxStr {}
// SAFETY: `ThinBoxStr` has no interior mutability, identical to `Box<str>`.
#[allow(unsafe_code)]
unsafe impl Sync for ThinBoxStr {}

impl ThinBoxStr {
    #[inline]
    fn layout_for(len: usize) -> alloc::alloc::Layout {
        let total = core::mem::size_of::<u32>()
            .checked_add(len)
            .expect("literal length overflow");
        alloc::alloc::Layout::from_size_align(total, core::mem::align_of::<u32>())
            .expect("valid ThinBoxStr layout")
    }

    #[cold]
    #[inline(never)]
    #[allow(unsafe_code)] // single-allocation thin UTF-8 string for `SharableLiteral::Owned`
    fn from_str(s: &str) -> Self {
        let bytes = s.as_bytes();
        let len_u32 = u32::try_from(bytes.len()).expect("literal length exceeds u32::MAX");
        let len = bytes.len();
        let layout = Self::layout_for(len);
        // SAFETY: `layout.size() >= size_of::<u32>() > 0`. On null we invoke `handle_alloc_error`.
        // The buffer has `size_of::<u32>() + len` bytes aligned to `align_of::<u32>()`, so
        // writing `len_u32` at offset 0 and copying `len` UTF-8 bytes at offset `size_of::<u32>()`
        // is strictly in-bounds and properly aligned.
        unsafe {
            let raw = alloc::alloc::alloc(layout);
            if raw.is_null() {
                alloc::alloc::handle_alloc_error(layout);
            }
            let header = raw.cast::<u32>();
            header.write(len_u32);
            let data = raw.add(core::mem::size_of::<u32>());
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), data, len);
            Self {
                ptr: core::ptr::NonNull::new_unchecked(header),
            }
        }
    }

    #[inline]
    #[allow(unsafe_code)] // reads the immutable `[len: u32, utf8: [u8; len]]` allocation built in `from_str`
    fn as_str(&self) -> &str {
        // SAFETY: `self.ptr` points to a live allocation initialized by `from_str` with `len`
        // followed by `len` valid UTF-8 bytes.
        unsafe {
            let header = self.ptr.as_ptr();
            let len = *header as usize;
            let data = header.cast::<u8>().add(core::mem::size_of::<u32>());
            let bytes = core::slice::from_raw_parts(data, len);
            core::str::from_utf8_unchecked(bytes)
        }
    }
}

impl Clone for ThinBoxStr {
    #[cold]
    #[inline(never)]
    fn clone(&self) -> Self {
        Self::from_str(self.as_str())
    }
}

impl Drop for ThinBoxStr {
    #[cold]
    #[inline(never)]
    #[allow(unsafe_code)] // releases the single allocation created by `from_str`
    fn drop(&mut self) {
        // SAFETY: `self.ptr` was allocated with `Self::layout_for(len)` in `from_str` and is
        // uniquely owned by `self`.
        unsafe {
            let header = self.ptr.as_ptr();
            let len = *header as usize;
            let layout = Self::layout_for(len);
            alloc::alloc::dealloc(header.cast::<u8>(), layout);
        }
    }
}

/// The source spelling an [`OwnedValue::NumberLiteral`] carries: inline,
/// heap-owned, or refcounted once a bind has promoted it (#3191).
///
/// [`SharableString`]'s twin. Short spellings (up to 14 bytes) live inline with
/// zero heap allocation; longer spellings use a single thin heap allocation.
///
/// jq compares a number *literal* by address in `jv_identical` (a computed
/// number, `Int`/`Float` here, by value), so a bound document number needs
/// shared storage for the same reason a bound string does. The spelling is
/// never written, so there is no copy-on-write point; consuming a shared
/// one by value ([`into_boxed`](Self::into_boxed)) copies.
///
/// `Inline { len: u8, buf: [u8; 14] } | Owned(ThinBoxStr) | Shared(Rc<Box<str>>)`
/// stays 16 bytes (1 tag byte + up to 15 payload bytes, with thin 8-byte pointers in
/// the heap arms), so `NumberLiteral` stays 32 bytes and `OwnedValue` stays 32 bytes.
pub struct SharableLiteral(core::mem::ManuallyDrop<SharableLiteralInner>);

/// [`SharableLiteral`]'s three states.
enum SharableLiteralInner {
    Inline {
        len: u8,
        buf: [u8; INLINE_LITERAL_CAP],
    },
    Owned(ThinBoxStr),
    Shared(alloc::rc::Rc<Box<str>>),
}

impl SharableLiteral {
    #[cold]
    #[inline(never)]
    fn drop_heap(&mut self) {
        // SAFETY: Called only from `Drop::drop` when the inner value is non-`Inline`.
        #[allow(unsafe_code)]
        unsafe {
            core::mem::ManuallyDrop::drop(&mut self.0);
        }
    }

    #[cold]
    #[inline(never)]
    fn clone_heap(&self) -> Self {
        match &*self.0 {
            SharableLiteralInner::Owned(s) => Self(core::mem::ManuallyDrop::new(
                SharableLiteralInner::Owned(s.clone()),
            )),
            SharableLiteralInner::Shared(rc) => Self(core::mem::ManuallyDrop::new(
                SharableLiteralInner::Shared(alloc::rc::Rc::clone(rc)),
            )),
            SharableLiteralInner::Inline { len, buf } => {
                Self(core::mem::ManuallyDrop::new(SharableLiteralInner::Inline {
                    len: *len,
                    buf: *buf,
                }))
            }
        }
    }
}

impl Drop for SharableLiteral {
    #[inline]
    fn drop(&mut self) {
        if !matches!(*self.0, SharableLiteralInner::Inline { .. }) {
            self.drop_heap();
        }
    }
}

impl Clone for SharableLiteral {
    #[inline]
    fn clone(&self) -> Self {
        match *self.0 {
            SharableLiteralInner::Inline { len, buf } => {
                Self(core::mem::ManuallyDrop::new(SharableLiteralInner::Inline {
                    len,
                    buf,
                }))
            }
            _ => self.clone_heap(),
        }
    }
}

#[cfg(target_pointer_width = "64")]
const _: () = {
    assert!(core::mem::size_of::<SharableLiteral>() == 16);
    assert!(core::mem::size_of::<ArrayVec>() == 24);
    assert!(core::mem::size_of::<ObjectMap>() == 16);
    assert!(core::mem::size_of::<OwnedValue>() == 32);
    // `NodeSource` sits behind an `Rc`, so its own width costs only containers that carry one.
    assert!(core::mem::size_of::<Option<SrcRef>>() == 8);
};

impl SharableLiteral {
    /// See `SharableString::promote`.
    #[inline]
    pub(crate) fn promote(&mut self) {
        if !matches!(*self.0, SharableLiteralInner::Shared(_)) {
            let boxed = Box::<str>::from(&**self);
            let old = core::mem::replace(
                &mut *self.0,
                SharableLiteralInner::Shared(alloc::rc::Rc::new(boxed)),
            );
            drop(old);
        }
    }

    /// See [`SharableString::ptr_eq`].
    #[inline]
    pub fn ptr_eq(&self, other: &Self) -> bool {
        match (&*self.0, &*other.0) {
            (SharableLiteralInner::Shared(a), SharableLiteralInner::Shared(b)) => {
                alloc::rc::Rc::ptr_eq(a, b)
            }
            _ => false,
        }
    }

    /// Whether this handle is on promoted, refcounted storage.
    #[inline]
    pub fn is_shared(&self) -> bool {
        matches!(*self.0, SharableLiteralInner::Shared(_))
    }

    /// Consume the wrapper, yielding the spelling -- by move when this handle
    /// was the last shared one, by copy otherwise.
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn into_boxed(mut self) -> Box<str> {
        // SAFETY: We move out the inner `ManuallyDrop` value and immediately `forget(self)` so
        // `Drop::drop` does not run on the moved-out storage.
        #[allow(unsafe_code)]
        let inner = unsafe { core::mem::ManuallyDrop::take(&mut self.0) };
        core::mem::forget(self);
        match inner {
            SharableLiteralInner::Inline { len, buf } => {
                // SAFETY: `Inline` is only ever constructed from valid UTF-8 with `len <= INLINE_LITERAL_CAP`.
                #[allow(unsafe_code)]
                let s = unsafe { core::str::from_utf8_unchecked(&buf[..usize::from(len)]) };
                Box::<str>::from(s)
            }
            SharableLiteralInner::Owned(s) => Box::<str>::from(s.as_str()),
            SharableLiteralInner::Shared(rc) => {
                alloc::rc::Rc::try_unwrap(rc).unwrap_or_else(|rc| {
                    note_scalar_copy!(LiteralCopy);
                    (*rc).clone()
                })
            }
        }
    }
}

impl Deref for SharableLiteral {
    type Target = str;

    #[inline]
    fn deref(&self) -> &str {
        match &*self.0 {
            SharableLiteralInner::Inline { len, buf } => {
                // SAFETY: `Inline` is only ever constructed from valid UTF-8 with `len <= INLINE_LITERAL_CAP`.
                #[allow(unsafe_code)]
                unsafe {
                    core::str::from_utf8_unchecked(buf.get_unchecked(..usize::from(*len)))
                }
            }
            SharableLiteralInner::Owned(s) => s.as_str(),
            SharableLiteralInner::Shared(rc) => rc,
        }
    }
}

impl PartialEq for SharableLiteral {
    #[inline]
    fn eq(&self, other: &Self) -> bool {
        **self == **other
    }
}

impl Eq for SharableLiteral {}

impl core::fmt::Debug for SharableLiteral {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Debug::fmt(&**self, f)
    }
}

impl core::fmt::Display for SharableLiteral {
    #[inline]
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        core::fmt::Display::fmt(&**self, f)
    }
}

impl AsRef<str> for SharableLiteral {
    #[inline]
    fn as_ref(&self) -> &str {
        self
    }
}

impl core::borrow::Borrow<str> for SharableLiteral {
    #[inline]
    fn borrow(&self) -> &str {
        self
    }
}

impl From<&str> for SharableLiteral {
    #[inline]
    fn from(s: &str) -> Self {
        let bytes = s.as_bytes();
        if bytes.len() <= INLINE_LITERAL_CAP {
            let mut buf = [0u8; INLINE_LITERAL_CAP];
            buf[..bytes.len()].copy_from_slice(bytes);
            Self(core::mem::ManuallyDrop::new(SharableLiteralInner::Inline {
                len: bytes.len() as u8,
                buf,
            }))
        } else {
            Self(core::mem::ManuallyDrop::new(SharableLiteralInner::Owned(
                ThinBoxStr::from_str(s),
            )))
        }
    }
}

impl From<Box<str>> for SharableLiteral {
    #[inline]
    fn from(s: Box<str>) -> Self {
        Self::from(&*s)
    }
}

impl From<String> for SharableLiteral {
    #[inline]
    fn from(s: String) -> Self {
        Self::from(s.as_str())
    }
}

impl From<SharableLiteral> for Box<str> {
    #[inline]
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    fn from(s: SharableLiteral) -> Self {
        s.into_boxed()
    }
}

/// What a [`OwnedValue::SpelledScalar`] resolved to (ADR-0028, #2802).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScalarKind {
    /// Resolves to `null`.
    Null,
    /// Resolves to `true`.
    True,
    /// Resolves to `false`.
    False,
}

impl ScalarKind {
    /// The canonical value this kind resolves to.
    pub const fn canonical(self) -> OwnedValue {
        match self {
            Self::Null => OwnedValue::Null,
            Self::True => OwnedValue::Bool(true),
            Self::False => OwnedValue::Bool(false),
        }
    }

    /// The boolean this kind resolves to, or `None` for a null.
    pub const fn as_bool(self) -> Option<bool> {
        match self {
            Self::Null => None,
            Self::True => Some(true),
            Self::False => Some(false),
        }
    }

    /// The canonical value's JSON text.
    pub const fn canonical_text(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::True => "true",
            Self::False => "false",
        }
    }

    /// jq's name for the type this kind resolves to.
    pub(crate) const fn type_name(self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::True | Self::False => "boolean",
        }
    }
}

/// An owned JSON value.
///
/// This is used for values that are constructed during evaluation
/// (array/object construction, arithmetic results, etc.) rather than
/// references into the original JSON document.
/// Equality is *jq value equality*, not structural equality -- see the
/// hand-written [`PartialEq`] impl below. In particular `Int(1) == Float(1.0)`.
#[derive(Debug, Clone)]
pub enum OwnedValue {
    /// JSON null
    Null,
    /// JSON boolean
    Bool(bool),
    /// JSON integer (stored as i64 for precision)
    Int(i64),
    /// JSON floating-point number
    Float(f64),
    /// A number materialized straight from a document token or a filter's
    /// own literal text, carrying jq's exact source spelling (e.g. `1e100`,
    /// `1.0`, `-0.0`) alongside its parsed value.
    ///
    /// Produced by `to_owned`-style conversions out of a document cursor,
    /// and (since #1035) by `Literal::NumberLiteral`'s own evaluation --
    /// every *other* constructor keeps using [`Int`](Self::Int)/
    /// [`Float`](Self::Float) directly. Arithmetic, comparison, and math
    /// builtins treat this exactly like `Int`/`Float` for computation --
    /// only formatting (`to_json`, `tostring`, `@json`, string
    /// interpolation, error-message previews) prefers the literal. The
    /// moment a value passes through an operation that produces a *new*
    /// number, the result collapses to plain `Int`/`Float` (see
    /// `into_plain_number`) -- matching jq, where only values that reach
    /// output untouched keep their original spelling.
    NumberLiteral(NumberRepr, SharableLiteral),
    /// A yq document's `null`, `true` or `false` written other than as the canonical
    /// `null`/`true`/`false` (`~`, `Null`, `NULL`, an empty value, `True`, `TRUE`, `False`,
    /// `FALSE`, a tag-forced `!!bool`/`!!null` text), carrying the source text alongside what it
    /// resolved to (ADR-0028, #2802).
    ///
    /// Built only under yq semantics and only from a document, so jq mode and every canonical
    /// document build exactly what they built before. A reader that wants the text (`tostring`,
    /// `==`, interpolation, re-emit) reads it; every other reader asks
    /// [`OwnedValue::canonical`] and sees `Null`/`Bool`. Produced for the null spellings since
    /// P2; the bool spellings are P3's and the tag-forced forms come after it.
    SpelledScalar(ScalarKind, SharableLiteral),
    /// JSON string (inline, or refcounted once a bind has promoted it --
    /// see [`SharableString`] for why, #3191)
    String(SharableString),
    /// JSON array (the elements are held behind one refcounted pointer and
    /// copied on the first write through a shared handle -- see
    /// [`ArrayVec`] for why)
    Array(ArrayVec),
    /// JSON object (insertion order preserved like jq; the map is held
    /// behind one refcounted pointer -- see [`ObjectMap`] for why)
    Object(ObjectMap),
}

impl Teardown for OwnedValue {
    const ITERATIVE: bool = true;

    #[inline]
    fn share_note_of_alike_keys(map: &mut ObjectMap, rest: &KeyNote) -> bool {
        map.take_shared_note(rest)
    }

    #[inline]
    fn is_unique_container(&self) -> bool {
        match self {
            Self::Array(items) => !items.is_shared() && !items.inner.is_empty(),
            Self::Object(map) => map.is_detachable(),
            _ => false,
        }
    }

    #[inline]
    fn is_nonempty_container(&self) -> bool {
        match self {
            Self::Array(items) => !items.inner.is_empty(),
            Self::Object(map) => map.has_entries(),
            _ => false,
        }
    }

    #[inline]
    fn teardown_step(&mut self, parent: &mut Option<Self>) -> TeardownStep<Self> {
        match self {
            Self::Array(items) => items.teardown_step(parent),
            Self::Object(map) => map.teardown_step(parent),
            _ => TeardownStep::Done,
        }
    }

    #[inline]
    fn teardown_pop_parent(&mut self) -> Option<Self> {
        match self {
            Self::Array(items) => items.teardown_pop_parent(),
            Self::Object(map) => map.teardown_pop_parent(),
            _ => None,
        }
    }
}

impl OwnedValue {
    /// This value as a type test sees it: a [`SpelledScalar`](Self::SpelledScalar) becomes the
    /// `Null`/`Bool` it resolved to, anything else is returned unchanged (ADR-0028).
    #[inline]
    pub fn canonical(&self) -> Cow<'_, Self> {
        match self {
            Self::SpelledScalar(kind, _) => Cow::Owned(kind.canonical()),
            other => Cow::Borrowed(other),
        }
    }

    /// [`canonical`](Self::canonical) by value, for an operator that computes with its operands
    /// and so never needs the text.
    #[inline]
    pub(crate) fn into_canonical(self) -> Self {
        match self {
            Self::SpelledScalar(kind, _) => kind.canonical(),
            other => other,
        }
    }

    /// Create a null value.
    pub fn null() -> Self {
        Self::Null
    }

    /// Create a boolean value.
    pub fn bool(b: bool) -> Self {
        Self::Bool(b)
    }

    /// Create an integer value.
    pub fn int(n: i64) -> Self {
        Self::Int(n)
    }

    /// Create a float value.
    pub fn float(f: f64) -> Self {
        Self::Float(f)
    }

    /// A *document-sourced* float with no preservable source literal left,
    /// materialized so its provenance survives into `OwnedValue` (#2438).
    ///
    /// Two document shapes reach `OwnedValue` as a bare `f64` with their
    /// spelling already gone: a YAML integer-shaped scalar too big for `i64`
    /// (`a: 99999999999999999999`), and a tag-forced float whose text is
    /// integer-shaped (`a: !!float 100000000000000000000`). Real yq spells
    /// both out in full decimal wherever it re-serializes them, at *any*
    /// magnitude -- `yq -o json '[.a]'` on the first answers
    /// `[100000000000000000000.0]`, not `[1e+20]` -- while a genuinely
    /// **computed** float of the identical magnitude gets scientific
    /// notation there instead (`yq -o json '[1e20 * 1]'` answers `[1e+20]`).
    /// Both captured live from yq v4.53.3.
    ///
    /// Since the two are the same `f64`, no magnitude threshold can separate
    /// them downstream -- which is exactly what #2438 hit: the reindex
    /// bridge (`to_json_for_reindex`) used to force the decimal spelling on
    /// *every* bare yq-mode `Float` so the document cases would survive it,
    /// which spelled `[.a * 1e100]` as a 101-digit expansion where real yq
    /// prints `1e+100`. Recording the provenance here, at the one boundary
    /// that still knows it, lets the bridge apply yq's own threshold
    /// ([`crate::yaml::yq_float_is_scientific`]) to everything else.
    ///
    /// Only above/below yq's threshold: inside the everyday range the
    /// decimal spelling *is* what the bridge would have produced anyway, and
    /// baking a literal there would leak into the string builtins that read
    /// it (`!!float 2 | tostring` must stay `2`, #1090/#1176). Non-finite
    /// floats have no decimal spelling at all and stay bare.
    ///
    /// Mode-less on purpose (#2936): the spelling baked here is a double's
    /// own exact decimal expansion, and rounding that to 17 significant
    /// digits parses back to the same double (17 digits round-trip every
    /// `f64`), so jq's literal model and the plain parse agree on it. The
    /// plain `parse_i64_or_f64` states that directly rather than picking a
    /// mode that cannot matter.
    #[must_use]
    pub fn from_document_float(f: f64) -> Self {
        if f.is_finite() && crate::yaml::yq_float_is_scientific(f) {
            let text = crate::yaml::format_float_with_fraction(f);
            match parse_i64_or_f64(&text) {
                Some(repr) => Self::NumberLiteral(repr, text.into()),
                None => Self::Float(f), // patchcov: coverage tolerate-line reason="unreachable: `format_float_with_fraction` of a finite double is always RFC 8259 number text, which `parse_i64_or_f64` reads (#2936)"
            }
        } else {
            Self::Float(f)
        }
    }

    /// Create a number that carries its document source text.
    ///
    /// Parses `literal` the same way every document-materializing conversion
    /// decides between the two representations: try `i64` first, fall back
    /// to `f64`. Falls back to [`Null`](Self::Null) if `literal` parses as
    /// neither (should not happen for a valid document number token, but
    /// matches how every other decode-failure path in this codebase
    /// represents "not actually a number" — #966).
    ///
    /// `S` decides the double a non-`i64` literal carries (#2936): jq's
    /// 17-digit-rounded one under `DECNUMBER_LITERALS`, the plain parse for
    /// yq -- see [`parse_i64_or_f64_in`]. There is deliberately no
    /// mode-less form: a funnel left without a mode would keep the plain
    /// parse in jq mode and nothing would fail, which is how #2906 left the
    /// float half of this behind.
    pub(crate) fn from_number_literal<S: EvalSemantics>(literal: &str) -> Self {
        // #1071: a YAML document's `.inf`/`-.INF`/`.NaN` is not JSON number
        // text, so the parse below cannot read it. yq keeps the spelling, jq's
        // number model has no such literal and reads the double.
        // Every spelling is `.`/`+`/`-`-led and at most five bytes: the gate keeps the
        // table scan off every ordinary number.
        let gated =
            literal.len() <= 5 && matches!(literal.as_bytes().first(), Some(b'.' | b'+' | b'-'));
        if let Some(f) = gated
            .then(|| crate::yaml::nonfinite_literal_value(literal))
            .flatten()
        {
            return if S::TAG == EvalTag::Yq {
                Self::NumberLiteral(NumberRepr::Float(f), literal.into())
            } else {
                Self::Float(f)
            };
        }
        let Some(repr) = parse_i64_or_f64_in::<S>(literal) else {
            // #8594: `1_000.5` is no JSON number, but it is a float of a YAML document.
            if S::TAG == EvalTag::Yq && literal.contains('_') {
                if let crate::yaml::ResolvedScalar::Float(f) =
                    crate::yaml::resolve_plain_yq(literal)
                {
                    return Self::NumberLiteral(NumberRepr::Float(f), literal.into());
                }
            }
            // #2802: `0x1f`/`0o17` is no JSON number, but it is an integer of a YAML document
            // (and `0x-10`, which yq's arithmetic writes, #3027).
            // jq's number model reads only the forms a YAML document can hold as an integer.
            if let Some(n) = crate::yaml::spelled_int_value(literal).filter(|_| {
                S::TAG == EvalTag::Yq
                    || matches!(
                        crate::yaml::resolve_plain(literal),
                        crate::yaml::ResolvedScalar::Int(_)
                    )
                    || crate::yaml::is_signed_prefixed_int_text(literal)
            }) {
                return Self::spelled_int::<S>(n, literal);
            }
            return Self::Null;
        };
        match repr {
            // #6866: yq reads a zero-padded `08` as a float, and keeps its spelling.
            NumberRepr::Int(n)
                if S::TAG == EvalTag::Yq && crate::yaml::is_zero_padded_with_8_or_9(literal) =>
            {
                Self::NumberLiteral(
                    NumberRepr::Float(literal.parse().unwrap_or(n as f64)),
                    literal.into(),
                )
            }
            // jq's own lenient literals (`007`, `+5`) stay literals in either mode.
            NumberRepr::Int(n) if S::TAG == EvalTag::Yq && crate::yaml::is_spelled_int(literal) => {
                Self::spelled_int::<S>(n, literal)
            }
            repr => Self::NumberLiteral(repr, literal.into()),
        }
    }

    /// Like `from_number_literal` (private, this file only), but parses
    /// straight to a plain `Int`/`Float` (or [`Null`](Self::Null) on parse
    /// failure, same fallback) without ever wrapping `literal` in
    /// [`NumberLiteral`](Self::NumberLiteral) first.
    ///
    /// `pub`, not `pub(crate)`: #999's own motivation for this function is
    /// a caller (yq's own `--input-format json` path, #978) that lives in
    /// the CLI binary crate, which only sees this library's `pub` surface.
    /// `from_number_literal(literal).into_plain_number()` would still pay
    /// for and immediately discard the `Box<str>` allocation
    /// `from_number_literal` always makes -- exactly the cost a caller that
    /// never wants the source spelling in the first place shouldn't have
    /// to pay, and the reason this exists as its own function rather than
    /// that two-call sequence.
    ///
    /// A whole-valued float becomes an `Int` (#2902): real yq's JSON decoder
    /// types `1.0`, `1e2`, `-0.0` and `20000000000.0` as `!!int` and prints
    /// them `1`, `100`, `0`, `20000000000` -- as does a decimal too big for
    /// `i64`'s exact range but whose saturated conversion still round-trips
    /// (`9223372036854775808.0` is `9223372036854775807`, `!!int`), while
    /// `1e19`, `1e300` and `2.5` stay `!!float`; all captured live from yq
    /// v4.53.3 with `-p json`. The rule is Go's `f == float64(int64(f))`
    /// with a saturating cast, which Rust's `as` also is. Until #2902 the
    /// `--slurp`/`--inplace` DOM route got the same rendering by accident:
    /// the reindex bridge spelled a bare whole `Float` as `100` in jq mode
    /// and reparsed it as an integer literal.
    pub fn from_number_literal_plain(literal: &str) -> Self {
        match parse_i64_or_f64(literal) {
            // The rule is shared with the cursor route's JSON scalars
            // (`resolve_plain_sourced`), which typed these as floats until
            // #3577.
            Some(NumberRepr::Float(f)) => match crate::yaml::whole_float_as_int(f) {
                Some(i) => Self::Int(i),
                None => Self::Float(f),
            },
            repr => Self::plain_number_from_repr(repr),
        }
    }

    /// The shared "parsed repr -> plain scalar" mapping
    /// [`from_number_literal_plain`](Self::from_number_literal_plain) and
    /// [`from_number_bytes`](Self::from_number_bytes)'s own final fallback
    /// both need -- previously duplicated verbatim at each site (#999
    /// review).
    fn plain_number_from_repr(repr: Option<NumberRepr>) -> Self {
        match repr {
            Some(NumberRepr::Int(i)) => Self::Int(i),
            Some(NumberRepr::Float(f)) => Self::Float(f),
            None => Self::Null,
        }
    }

    /// Like [`from_number_literal`](Self::from_number_literal), taking an
    /// already-owned `Box<str>` (e.g. from `JqValue::NumberLiteral`).
    pub(crate) fn from_number_literal_boxed<S: EvalSemantics>(literal: Box<str>) -> Self {
        Self::from_number_literal::<S>(&literal)
    }

    /// A YAML integer written other than the way it prints (`0x1f`, `0o17`, `01`, `+5`, #2802):
    /// yq keeps the spelling it echoes. jq's number model has no `0x1f` literal and reads the
    /// number, as it did before the spelling was kept.
    pub(crate) fn spelled_int<S: EvalSemantics>(n: i64, spelling: &str) -> Self {
        if S::TAG == EvalTag::Yq {
            Self::NumberLiteral(NumberRepr::Int(n), spelling.into())
        } else {
            Self::Int(n)
        }
    }

    /// The reindex bridge's NaN/infinity tokens (#472/#1083), decoded to
    /// the bare `f64` they stand for; `None` for anything else.
    ///
    /// Spelling only, with no notion of where `bytes` came from: a user
    /// document can hold the same bytes (#3034). Its one caller outside
    /// tests is `JsonNumber::bridge_value` (`src/json/light.rs`), which
    /// checks provenance first; decode a document number through that, or
    /// through [`from_json_number`](Self::from_json_number), never through
    /// this directly.
    #[doc(hidden)]
    #[must_use]
    pub fn bridge_nonfinite_from_bytes(bytes: &[u8]) -> Option<f64> {
        if is_nan_sentinel(bytes) {
            return Some(f64::NAN);
        }
        if let Some(f) = parse_nan_instance_token(bytes) {
            return Some(f);
        }
        if let Some(f) = is_infinity_sentinel(bytes).map(|negative| {
            if negative {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            }
        }) {
            return Some(f);
        }
        // #1071: the token for a document `.inf`/`.NaN` is non-finite too.
        crate::json::validate::parse_nonfinite_literal_token(bytes)
            .and_then(crate::yaml::nonfinite_literal_value)
    }

    /// Materialize a document number read through a cursor: the reindex
    /// bridge's value when the span is one of its tokens *and* was read
    /// through the bridge's own index
    /// ([`JsonNumber::bridge_value`](crate::json::light::JsonNumber::bridge_value)),
    /// otherwise [`from_number_bytes`](Self::from_number_bytes) on the raw
    /// span.
    ///
    /// Every call site holding a `JsonNumber` goes through this rather than
    /// `from_number_bytes(n.raw_bytes())`: the raw bytes alone cannot say
    /// whether `9e999e999` is the bridge's NaN or a malformed number a user
    /// wrote (#3034). A token going in as a bare `Float` comes out as a bare
    /// `Float` (#2902), never a `NumberLiteral`.
    ///
    /// Under jq's number model a NaN spelled in the document (`NaN`, `-nan`,
    /// `sNaN`, ...) comes out as a parse instance keyed by the address of its
    /// token (#3309), so reading one position twice
    /// yields two values `==` agrees are the same instance. A bridge NaN is
    /// a computed one and stays a bare `Float`.
    pub fn from_json_number<S: EvalSemantics>(n: &crate::json::light::JsonNumber<'_>) -> Self {
        // #1071: a document `.inf`/`.NaN` the bridge carried, back as the literal it was.
        if let Some(literal) = n.bridge_nonfinite_literal() {
            return Self::from_number_literal::<S>(literal);
        }
        // #2802: a scalar the bridge carried under its spelling token reads as that text, never
        // as the token's digits. Only a yq spelled integer is written under it so far, and
        // `from_number_literal` keeps its spelling in yq mode.
        if let Some(spelling) = n.bridge_int_spelling() {
            // #6927: an integer the text alone reads as a float (`!!int 08`) crossed under the
            // integer's own token.
            if let Some(i) = crate::yaml::spelled_int_value(&spelling) {
                return Self::spelled_int::<S>(i, &spelling);
            }
            return Self::from_number_literal::<S>(&spelling);
        }
        // #6958: and a float whose text reads as an integer (`!!float 1_000`) under its own.
        if let Some(spelling) = n.bridge_float_spelling() {
            if let Some(f) = crate::yaml::underscored_float_value(&spelling) {
                return Self::NumberLiteral(NumberRepr::Float(f), spelling.into());
            }
            return Self::from_number_literal::<S>(&spelling);
        }
        if let Some(spelling) = n.bridge_spelling() {
            return Self::from_number_literal::<S>(&spelling);
        }
        // #6275: a computed integer comes back as the bare `Int` it was.
        if let Some(i) = n.bridge_computed_int() {
            return Self::Int(i);
        }
        if let Some(f) = n.bridge_value() {
            return Self::from_bridge_float(f);
        }
        // A YAML scalar's `+` is part of its text (#4921), and a bridge holds
        // exactly the text a literal stored, so this must agree with
        // `DocumentValue::number_literal` (#3069) in either mode.
        if let Some(text) = n.bridge_signed_overflowed_int() {
            return Self::from_number_literal::<S>(text);
        }
        let owned = match Self::from_number_bytes::<S>(n.raw_bytes()) {
            // `token_address` is `None` only for a bridge token, which
            // returned above.
            Self::Float(f) if S::DECNUMBER_LITERALS && f.is_nan() => {
                n.token_address().map_or(Self::Float(f), |address| {
                    Self::document_nan_instance(f.is_sign_negative(), address)
                })
            }
            other => other,
        };
        // #8643: `eval_prepared_lenient`'s `lenient_may_borrow` relies on non-bridge JSON
        // document numbers in jq mode never materializing as `OwnedValue::Int`.
        debug_assert!(
            !S::DECNUMBER_LITERALS || !matches!(owned, Self::Int(_)),
            "jq-mode JSON document number materialized as OwnedValue::Int: {:?}",
            n.raw_bytes()
        );
        owned
    }

    /// A NaN that jq *parsed* rather than computed, carrying the identity
    /// `token` of the parse that produced it (#3309).
    ///
    /// jq 1.7.1 compares two parsed NaNs by instance: `.a == .a` is `true`
    /// on `{"a":NaN}` while `.a == .b` on `{"a":NaN,"b":NaN}` is `false`, and
    /// every computed NaN (`nan`, `.a+0`, `-.a`) is unequal to everything.
    /// The identity rides in the NaN's payload bits
    /// ([`same_nan_instance`]), so `OwnedValue` does not grow, and in a
    /// `NumberLiteral` rather than a bare `Float` so that arithmetic, which
    /// always collapses a literal ([`into_plain_number`](Self::into_plain_number)),
    /// can never hand the identity on even where the hardware propagates the
    /// payload. The literal's text is `null`, what jq prints for a NaN, so
    /// every consumer that echoes a literal's spelling prints jq's answer.
    pub(crate) fn nan_instance(negative: bool, token: u64) -> Self {
        let sign = if negative { 1 << 63 } else { 0 };
        let bits = sign | QUIET_NAN_BITS | NAN_INSTANCE_TAG | (token & NAN_INSTANCE_TOKEN_MASK);
        Self::NumberLiteral(NumberRepr::Float(f64::from_bits(bits)), "null".into())
    }

    /// An infinity jq *parsed* rather than computed (#7469): a document's, `fromjson`'s or
    /// `tonumber`'s `Infinity`, `infinity` or `+Infinity` (decNumber's infinity).
    ///
    /// jq 1.7.1 keeps it as a decNumber literal, and two literals compare as exact decimals, so it
    /// orders above every finite literal, one past `DBL_MAX` included (`. > 1e1000` is `true`,
    /// `[., 1e1000] | unique` keeps both), where against a computed double it is the double
    /// infinity (`. == infinite`). A `NumberLiteral`, as a parsed NaN is
    /// ([`nan_instance`](Self::nan_instance)), so that arithmetic collapses it to the computed
    /// infinity. Its text is decNumber's word, which no other stored literal spells: the decimal
    /// comparison orders it past every finite literal ([`cmp_literal_texts`]), and the number
    /// formatter prints it as jq prints it, `DBL_MAX`'s text ([`format_number_jq_compat`]).
    pub(crate) fn parsed_infinity(negative: bool) -> Self {
        let (f, text) = if negative {
            (f64::NEG_INFINITY, "-Infinity")
        } else {
            (f64::INFINITY, "Infinity")
        };
        Self::NumberLiteral(NumberRepr::Float(f), text.into())
    }

    /// A double the reindex bridge decoded: the [`nan_instance`](Self::nan_instance)
    /// it was written from when it carries one's payload
    /// ([`push_nan_instance_token`]), a bare computed `Float` otherwise (#2902).
    pub(crate) fn from_bridge_float(f: f64) -> Self {
        if is_nan_instance(f) {
            Self::NumberLiteral(NumberRepr::Float(f), "null".into())
        } else {
            Self::Float(f)
        }
    }

    /// The [`nan_instance`](Self::nan_instance) of a NaN token read from a
    /// document, keyed by `address`, the token's first byte: every read of
    /// the same position shares it and no other live token does.
    pub(crate) fn document_nan_instance(negative: bool, address: usize) -> Self {
        Self::nan_instance(negative, address_nan_token(address))
    }

    /// A [`nan_instance`](Self::nan_instance) with an identity no other
    /// value holds: what one run of jq's parser makes of a NaN spelling
    /// (`tonumber`, `fromjson`, `--argjson`), each run a new instance.
    pub(crate) fn fresh_nan_instance(negative: bool) -> Self {
        Self::nan_instance(negative, fresh_nan_token())
    }

    /// Give every parsed NaN in `self` an identity of its own
    /// ([`fresh_nan_instance`](Self::fresh_nan_instance)), for a value that
    /// one fresh parse just built from text it indexed itself (#3309).
    ///
    /// That parse keyed each NaN by its token's address, which is unique
    /// only while the text is alive: the next `fromjson` of the same string,
    /// or of a new one the allocator placed at the same address, would key
    /// its NaNs identically, where jq makes new instances. `text` is what
    /// `self` was parsed from: when it cannot spell a NaN
    /// ([`may_spell_nan`](crate::json::validate::may_spell_nan)), the
    /// ordinary case, `self` comes back untouched without a walk.
    #[doc(hidden)]
    #[must_use]
    pub fn with_fresh_nan_instances(self, text: &[u8]) -> Self {
        fn holds_nan_instance(value: &OwnedValue) -> bool {
            match value {
                OwnedValue::NumberLiteral(NumberRepr::Float(f), _) => f.is_nan(),
                OwnedValue::Array(items) => items.iter().any(holds_nan_instance),
                OwnedValue::Object(fields) => {
                    fields.occurrences().any(|(_, v)| holds_nan_instance(v))
                }
                _ => false,
            }
        }
        fn refresh(value: &mut OwnedValue) {
            if let OwnedValue::NumberLiteral(NumberRepr::Float(f), _) = value {
                if f.is_nan() {
                    *value = OwnedValue::fresh_nan_instance(f.is_sign_negative());
                }
            } else if let OwnedValue::Array(items) = value {
                items.iter_mut().for_each(refresh);
            } else if let Some(fields) = value.as_object_mut() {
                fields.values_mut().for_each(refresh);
            }
        }
        let mut value = self;
        if crate::json::validate::may_spell_nan(text) && holds_nan_instance(&value) {
            refresh(&mut value);
        }
        value
    }

    /// Materialize raw JSON number-token bytes into the correctly-gated
    /// `OwnedValue` -- the single conversion every "raw bytes -> number"
    /// call site in this crate (including the CLI binary, hence `pub` not
    /// `pub(crate)`) should go through (#966 found at least 7 independent
    /// hand-rolled copies of this decision).
    ///
    /// Reads `bytes` as **user text**: the reindex bridge's number tokens
    /// (`9e999e999`, `8e999e999`, `1e0e0`, ...) are not decoded here and
    /// fall through to the lossy fallback like any other malformed span
    /// (`9e999e998`, `1e0e1`) -- #3034. A number read through a cursor, which
    /// may be over bridge text, goes through
    /// [`from_json_number`](Self::from_json_number) instead.
    ///
    /// Preserves the source spelling via
    /// [`NumberLiteral`](Self::NumberLiteral) only when `bytes` is valid
    /// RFC 8259 number syntax
    /// ([`is_valid_number`](crate::json::validate::is_valid_number));
    /// otherwise degrades to a plain `Int`/`Float`, or [`Null`](Self::Null)
    /// if neither parses. Skipping straight to `from_number_literal` for an
    /// invalid span (`007`, `1.2.3`) would let
    /// [`to_json`](Self::to_json)/[`number_str`](Self::number_str) echo it
    /// back out verbatim, since both always reproduce a `NumberLiteral`'s
    /// stored text unchanged.
    ///
    /// `S` is the number model the literal's double is read under (#2936);
    /// see `from_number_literal` and `parse_i64_or_f64_in` (both private).
    pub fn from_number_bytes<S: EvalSemantics>(bytes: &[u8]) -> Self {
        // jq reads a bare trailing dot as the integer and prints it as one (`99999999999999999.`
        // is `99999999999999999`, #6052), so keep the digits as the literal. Left to the lossy
        // fallback at the bottom it came back as `100000000000000000`. yq reads the token as a
        // float, and that fallback is its answer.
        if S::TAG != EvalTag::Yq {
            if let Some(digits) = crate::json::validate::strip_bare_trailing_dot(bytes) {
                return Self::from_number_bytes::<S>(digits);
            }
        }
        if crate::json::validate::is_valid_number(bytes) {
            return core::str::from_utf8(bytes).map_or(Self::Null, Self::from_number_literal::<S>);
        }
        // Real jq's own number reader also accepts a leading `.` (with or
        // without a preceding `-`) when at least one digit follows (`.5`
        // -> `0.5`, `-.5` -> `-0.5`) -- not valid per strict RFC 8259
        // (`is_valid_number` stays strict on purpose, shared by callers
        // this leniency shouldn't reach), but a real jq-accepted spelling
        // this crate's own document-input scanners now recognize as a
        // number span (`number_literal_end`, #1171). Preserve it the same
        // way #1094 preserves a leading zero -- `bytes` was already gated
        // by `number_literal_end` at the scan site, and
        // `Self::from_number_literal` (via `parse_i64_or_f64`) parses a
        // leading-dot float natively, so no separate reparse of the
        // original text is needed here. `has_leading_dot`, not a hand-rolled
        // check inline here: shared with `crate::json::light`'s
        // `DocumentValue::number_literal` implementation, which needs the
        // identical escape (#2240 code review).
        if crate::json::validate::has_leading_dot(bytes) {
            return core::str::from_utf8(bytes).map_or(Self::Null, Self::from_number_literal::<S>);
        }
        // Real jq's own number reader also tolerates a redundant leading
        // zero in the integer part (`007` -> `7`, `007e5` -> `7E+5`,
        // `007.500` -> `7.500`, trailing zeros and exponent notation
        // otherwise kept) -- confirmed live against jq 1.7.1. As with the
        // leading-dot case just above, materialize the *original* `bytes`
        // as the literal spelling, not a stripped copy: dropping the
        // redundant zero is purely a display-time concern
        // (`format_number_jq_compat` strips it in its plain-integer and
        // plain-decimal-without-exponent branches, the only branches that
        // echo `NumberLiteral` text verbatim -- every exponent-bearing
        // branch already reformats from the *parsed* value/exponent
        // digits, leading zeros and all, so it needs no separate
        // handling), not something the stored spelling itself needs to
        // already reflect. `bytes` was already gated by
        // `strip_redundant_leading_zeros` + `is_valid_number` below, so no
        // separate reparse of the original text is needed here (an
        // earlier draft of this fix stored the *stripped* text directly
        // here instead, duplicating the display-time fix at both
        // materializer call sites; review found it simpler to store the
        // original everywhere, matching the leading-dot case, and fix
        // display once). The *only* reason this needs handling here at
        // all: the CLI's own `--argjson`-style "normalize, retry" fix
        // (#1094, `normalize_leading_zero_numbers` in
        // `src/bin/succinctly/jq_runner.rs`, deleted by #2052 in favour of
        // `json::validate::validate_jq_lenient`) never reached here -- it
        // was a CLI-arg-only helper, not wired into this shared conversion, so
        // the plain document-input path (and `--argjson` too, since it
        // also ends up here) still fell all the way through to the lossy
        // `parse_i64_or_f64` below, losing the leading zero *and* any
        // exponent notation *and* any trailing zeros in one go (#1149).
        let zero_stripped = crate::json::validate::strip_redundant_leading_zeros(bytes);
        if let Some(stripped) = &zero_stripped {
            if crate::json::validate::is_valid_number(stripped) {
                return core::str::from_utf8(bytes)
                    .map_or(Self::Null, Self::from_number_literal::<S>);
            }
        }
        // Real jq's own number reader also tolerates a trailing `.`
        // immediately before an exponent marker (`1.e999` -> `1.0e999`,
        // `-1.e5` -> `-1.0e5`) -- not valid per strict RFC 8259 (`frac`
        // requires at least one digit after `.`), but real jq accepts it
        // and, crucially, still uses the *exact* decimal value to decide
        // how to print an out-of-range exponent: `1.e999` -> `1E+999`
        // there, not the double-precision-clamped
        // `1.7976931348623157e+308` a naive f64 parse produces (confirmed
        // live against jq 1.7.1, #2220). Same pattern as the leading-dot
        // and leading-zero escapes above: [`has_trailing_dot_before_exponent`]
        // checks whether inserting `0` right after the trailing `.` makes
        // the token strictly valid, and if so, still materialize the
        // *original* text as the literal spelling -- `Self::from_number_literal`
        // (via `parse_i64_or_f64`) parses a trailing-dot float natively, so
        // no separate reparse of the original text is needed here. A bare
        // trailing `.` with no exponent (`1.`) never reaches here in jq mode:
        // the top of this function drops the dot (#6052).
        //
        // Checked against the leading-zero-stripped form (when one
        // exists), not always `bytes` itself, so the two escapes compose:
        // a token can have both a redundant leading zero *and* a trailing
        // dot before its exponent at once (`007.e999` -> jq's `7E+999`,
        // confirmed live) -- neither escape alone fixes that, since each
        // only resolves its own half.
        let base = zero_stripped.as_deref().unwrap_or(bytes);
        if crate::json::validate::has_trailing_dot_before_exponent(base) {
            return core::str::from_utf8(bytes).map_or(Self::Null, Self::from_number_literal::<S>);
        }
        // decNumber's special values (#2877): `nan`, `sNaN12`, `-Infinity`,
        // `+inf`, ... are real `f64` values in jq 1.7.1 -- `type` is
        // `"number"`, `isnan`/`isinfinite` answer `true`, and only the
        // *printer* renders them as `null`/the `DBL_MAX` text -- which is
        // exactly what a bare `Float` already is here (`nan`/`infinite`, the
        // builtins, produce the same values and print identically). A
        // `NumberLiteral` carrying the word would instead make
        // `format_number_jq_compat` echo a bare `nan`, which is not a
        // number in either output language.
        //
        // The bridge's tokens are drawn from `[0-9.eE+-]` and this grammar
        // is letters, so the two can't collide; bridge decoding lives in
        // `from_json_number`, ahead of this whole function (#3034).
        if let Some(f) = crate::json::validate::jq_special_number(bytes) {
            // #7469: jq's parsed infinity is a literal, which a computed one is not.
            if f.is_infinite() && S::DECNUMBER_LITERALS {
                return Self::parsed_infinity(f.is_sign_negative());
            }
            return Self::Float(f);
        }
        // A leading `+` (#2877): `+X` behaves exactly like `X` in jq, and
        // the stored literal is the *unsigned* text (`+1.500` -> `1.500`,
        // see `strip_leading_plus`). The peel re-runs the strict grammar
        // and the three lenient escapes above on the unsigned text -- and
        // *only* those. This function decodes no bridge token at all
        // (#3034), so `+9e999e999` and `+1e0e0` fall through to the lossy
        // fallback below (`Null`, as `[+1.2.3]` does) rather than decode as
        // NaN or a computed float. `strip_leading_plus` only peels before a digit
        // or `.`, so a `+nan` was already `jq_special_number`'s above and
        // a doubled sign (`+-1`) stays out. `is_preservable_number_literal`
        // names the four gates above exactly, so the two spellings cannot
        // drift.
        if let Some(unsigned) = crate::json::validate::strip_leading_plus(bytes) {
            if crate::json::validate::is_preservable_number_literal(unsigned) {
                return core::str::from_utf8(unsigned)
                    .map_or(Self::Null, Self::from_number_literal::<S>);
            }
        }
        let Ok(s) = core::str::from_utf8(bytes) else {
            return Self::Null;
        };
        Self::plain_number_from_repr(parse_i64_or_f64_in::<S>(s))
    }

    /// Collapse a [`NumberLiteral`](Self::NumberLiteral) into a plain
    /// `Int`/`Float`, dropping the source text. A no-op for every other
    /// variant.
    ///
    /// Every operation that *computes* with a number rather than passing it
    /// through untouched should normalize its operands through this first --
    /// but only immediately before the arm that actually computes, not
    /// eagerly for every arm an operator function might take. An operand
    /// that a relocation-shaped arm (`null`-passthrough, array-append, a
    /// merge no-op, ...) hands back unchanged must keep its own spelling
    /// (`arith_add`, #1143); calling this at the top of the whole function,
    /// before the match even runs, silently strips it there too.
    pub fn into_plain_number(self) -> Self {
        match self {
            Self::NumberLiteral(NumberRepr::Int(n), _) => Self::Int(n),
            Self::NumberLiteral(NumberRepr::Float(f), _) => Self::Float(f),
            other => other,
        }
    }

    /// The exact text this number should render as: the source literal when
    /// present, otherwise the parsed value's own `Display` formatting.
    /// `None` for non-numbers.
    ///
    /// Deliberately does not special-case NaN/Infinity -- callers that need
    /// JSON's "null" substitution (`to_json`, the error-preview streamer)
    /// check that themselves before falling back to this, e.g. via
    /// `self.as_f64().is_some_and(f64::is_nan)`.
    pub fn number_str(&self) -> Option<Cow<'_, str>> {
        match self {
            Self::Int(n) => Some(Cow::Owned(n.to_string())),
            // #2456: was a bare `f.to_string()`, matching `jq_bare_float_display`'s
            // own pre-fix bug (this is jq mode's own rendering convention --
            // `numeric_display_string`'s yq-mode arms always return before
            // reaching here for a `Float`).
            Self::Float(f) => Some(Cow::Owned(jq_bare_float_display(*f))),
            // #2802: a spelled integer prints as the number it is in a message.
            // A negative zero is the exception (#7468): its sign lives in the spelling
            // (`-00`), which an `i64` has no room for, so it goes through the formatter,
            // which keeps it as jq prints it (`-0`).
            Self::NumberLiteral(NumberRepr::Int(n), literal)
                if crate::yaml::is_spelled_int(literal)
                    && !(*n == 0 && literal.starts_with('-')) =>
            {
                Some(Cow::Owned(n.to_string()))
            }
            Self::NumberLiteral(_, literal) => {
                Some(Cow::Owned(format_number_jq_compat(literal.as_bytes())))
            }
            _ => None,
        }
    }

    /// Create a string value.
    #[inline]
    pub fn string(s: impl Into<SharableString>) -> Self {
        Self::String(s.into())
    }

    /// Create an empty array.
    pub fn array() -> Self {
        Self::Array(ArrayVec::new())
    }

    /// Create an array from a vector of values.
    pub fn array_from(values: Vec<Self>) -> Self {
        Self::Array(values.into())
    }

    /// Create an exact-sized array from `values[start..]`, leaving `values`
    /// truncated to `start` (#8568).
    #[inline]
    pub(crate) fn array_from_tail(values: &mut Vec<Self>, start: usize) -> Self {
        Self::Array(ArrayVec::from_vec_tail(values, start))
    }

    /// Create an empty object.
    pub fn object() -> Self {
        Self::Object(FieldMap::new().into())
    }

    /// Whether this value and `other` are the same *storage* -- jq's
    /// `jv_identical` for arrays, objects, strings and number literals,
    /// which is pointer equality there (#2889; strings and literals #3191).
    ///
    /// A string or number literal has storage to compare only once a bind
    /// has promoted it (`SharableString::promote`); an inline one answers
    /// `false`. That is conservative, not exact: a bind in a program that
    /// reads no variable in path position declines to promote
    /// (`embed_table_push`'s `AnchorScope` gate), so a bound scalar can be
    /// inline -- safe only because the resolver certifying a marker in path
    /// position is this identity's one reader. `false` too for `null`,
    /// `bool`, a computed `Int`/`Float`, and a mismatched pairing: jq's
    /// identity for those is by value, a rule its callers here
    /// (`marker_identical`'s null/bool carve-out, `owned_value_eq`) apply
    /// separately, or a refusal (a computed number).
    ///
    /// Two readers: the embed table's `witness_of` (`std` only -- the
    /// table is a stub without a `thread_local!`) and the resolver's
    /// `marker_identical` (#3177), which reads it in every build, since
    /// pointer identity between a marker's value and the node the resolver
    /// stands on needs no table at all.
    pub(crate) fn shares_storage_with(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Array(a), Self::Array(b)) => a.ptr_eq(b),
            (Self::Object(a), Self::Object(b)) => a.ptr_eq(b),
            (Self::String(a), Self::String(b)) => a.ptr_eq(b),
            (Self::NumberLiteral(_, a), Self::NumberLiteral(_, b)) => a.ptr_eq(b),
            _ => false,
        }
    }

    /// Give every string and number literal in this tree its own shared
    /// storage, so that [`jv_identical`] answers for them as jq's
    /// `jv_identical` does for the `jv`s `jv_parse` allocates (#5223, D5.1).
    ///
    /// The path-mode interpreter's input is a document materialized for it
    /// alone, so its tree is uniquely owned: the containers' copy-on-write
    /// points (`Rc::make_mut`) do not copy here, and each container keeps the
    /// storage it was built with. Computed numbers (`Int`/`Float`) have no
    /// storage in jq either and are left as they are; a JSON document's
    /// numbers all materialize as `NumberLiteral`s, which this promotes.
    ///
    /// An object's keys get storage of their own too, one per object (#7401):
    /// jq's `keys`, `keys_unsorted` and `.[]` hand out the object's own key
    /// `jv`, so two reads of one key are identical, and the reader's sharing
    /// of one key among sibling records (#7260) would make keys of two
    /// objects identical where jq's parser allocated each.
    ///
    /// With `keys` false the keys are left as they were read: for a run that
    /// can never hand a key out as a value, where no key's identity can be
    /// asked, so that storage would only cost an allocation per key (#7489).
    pub(crate) fn promote_identities(&mut self, keys: bool) {
        if keys {
            self.promote_identities_in::<true>();
        } else {
            self.promote_identities_in::<false>();
        }
    }

    /// [`promote_identities`](Self::promote_identities) with the choice made
    /// once per walk, not per object.
    fn promote_identities_in<const KEYS: bool>(&mut self) {
        match self {
            Self::String(s) => s.promote(),
            Self::NumberLiteral(_, spelling) | Self::SpelledScalar(_, spelling) => {
                spelling.promote();
            }
            Self::Array(items) => items
                .iter_mut()
                .for_each(Self::promote_identities_in::<KEYS>),
            Self::Object(map) => {
                if KEYS {
                    map.own_keys();
                }
                map.values_mut()
                    .for_each(Self::promote_identities_in::<KEYS>);
            }
            Self::Null | Self::Bool(_) | Self::Int(_) | Self::Float(_) => {}
        }
    }

    /// Create an object from key-value pairs.
    pub fn object_from(pairs: impl IntoIterator<Item = (String, Self)>) -> Self {
        Self::Object(pairs.into_iter().collect())
    }

    /// One `{"key": key, "value": value}` entry, as `to_entries` builds it.
    ///
    /// The two keys share their storage with every entry built on this thread (#7260), as jq's
    /// entries hold its constant pool's one `"key"` and `"value"`: an entry is then its map and
    /// its two values, not two more 3- and 5-byte strings each.
    pub(crate) fn entry(key: Self, value: Self) -> Self {
        let (key_key, value_key) = entry_keys();
        Self::Object(FieldMap::from_two_distinct(key_key, key, value_key, value).into())
    }

    /// Check if this value is null.
    pub fn is_null(&self) -> bool {
        matches!(self, Self::Null | Self::SpelledScalar(ScalarKind::Null, _))
    }

    /// Check if this value is "truthy" (not null and not false).
    ///
    /// A [`SpelledScalar`](Self::SpelledScalar) is truthy as what it resolved to, which is yq's rule
    /// too: a document's `False` is falsy (ADR-0028's third amendment).
    pub fn is_truthy(&self) -> bool {
        !matches!(
            self,
            Self::Null
                | Self::Bool(false)
                | Self::SpelledScalar(ScalarKind::Null | ScalarKind::False, _)
        )
    }

    /// Whether this value is a number in any of its three representations
    /// (`Int`, `Float`, or `NumberLiteral`) -- i.e. whether
    /// `into_plain_number()` would collapse it to `Int`/`Float` rather than
    /// hand it back unchanged. A cheap, non-consuming peek (#1199, built on
    /// the existing [`Self::number_repr`] rather than re-matching the same
    /// variants a second time): lets a caller decide *before* moving an
    /// operand into `into_plain_number()` whether doing so is actually safe
    /// -- consuming a genuinely non-numeric operand (`String`/`Array`/
    /// `Object`/`Bool`/`Null`) that way is a no-op for the value itself,
    /// but discards the caller's own binding to the original, so an error
    /// message built from the post-collapse value loses a `NumberLiteral`'s
    /// source spelling for nothing -- see the arith_* functions' own
    /// catch-all arms.
    pub(crate) fn is_number(&self) -> bool {
        self.number_repr().is_some()
    }

    /// Whether this value is a number (any of [`Self::is_number`]'s three
    /// representations) or a [`Self::Bool`] -- the two scalar kinds
    /// `arith_add`'s yq-mode string-concatenation arm accepts on the
    /// non-`String` side (#2507: `0 + "x"`/`true + "x"` both concatenate in
    /// real yq, `[1,2] + "x"`/`{} + "x"` do not).
    pub(crate) fn is_number_or_bool(&self) -> bool {
        self.is_number() || self.as_bool().is_some()
    }

    /// Get the type name of this value.
    pub fn type_name(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Bool(_) => "boolean",
            Self::SpelledScalar(kind, _) => kind.canonical().type_name(),
            Self::Int(_) | Self::Float(_) | Self::NumberLiteral(..) => "number",
            Self::String(_) => "string",
            Self::Array(_) => "array",
            Self::Object(_) => "object",
        }
    }

    /// Convert to a boolean, if possible.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            Self::SpelledScalar(ScalarKind::True, _) => Some(true),
            Self::SpelledScalar(ScalarKind::False, _) => Some(false),
            _ => None,
        }
    }

    /// Convert to an i64, if possible.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Self::Int(n) => Some(*n),
            Self::Float(f) if (*f - (*f as i64 as f64)).abs() < f64::EPSILON => Some(*f as i64),
            Self::NumberLiteral(NumberRepr::Int(n), _) => Some(*n),
            Self::NumberLiteral(NumberRepr::Float(f), _)
                if (*f - (*f as i64 as f64)).abs() < f64::EPSILON =>
            {
                Some(*f as i64)
            }
            _ => None,
        }
    }

    /// Convert to an f64, if possible.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Int(n) => Some(*n as f64),
            Self::Float(f) => Some(*f),
            Self::NumberLiteral(NumberRepr::Int(n), _) => Some(*n as f64),
            Self::NumberLiteral(NumberRepr::Float(f), _) => Some(*f),
            _ => None,
        }
    }

    /// The parsed [`NumberRepr`] behind `Int`, `Float`, or `NumberLiteral`;
    /// `None` for every other variant.
    ///
    /// Lets a caller (e.g. the evaluators' `compare_values`) dispatch on
    /// exactly the same `(Int, Int)` / `(Float, Float)` / mixed pairing that
    /// [`numeric_repr_eq`] uses for `==`, regardless of which of the three
    /// variants either operand happens to be -- so ordering can't disagree
    /// with equality about the same pair of numbers.
    pub(crate) fn number_repr(&self) -> Option<NumberRepr> {
        match self {
            Self::Int(n) => Some(NumberRepr::Int(*n)),
            Self::Float(f) => Some(NumberRepr::Float(*f)),
            Self::NumberLiteral(repr, _) => Some(*repr),
            _ => None,
        }
    }

    /// Convert to a string reference, if possible.
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    /// Returns the source-document origin and optional presentation node handle
    /// carried beside a container value (`Array` or `Object`), or `None` for
    /// scalars and containers with no source handle (ADR-0030, #7243).
    #[doc(hidden)]
    #[inline]
    pub fn source(&self) -> Option<&NodeSource> {
        match self {
            Self::Array(arr) => arr.source(),
            Self::Object(obj) => obj.source(),
            _ => None,
        }
    }

    /// Returns the shared `Rc` to the source handle carried beside a container
    /// value, if any.
    #[doc(hidden)]
    #[inline]
    pub fn source_rc(&self) -> Option<&alloc::rc::Rc<NodeSource>> {
        match self {
            Self::Array(arr) => arr.source_rc(),
            Self::Object(obj) => obj.source_rc(),
            _ => None,
        }
    }

    /// Attaches `src` to this value if it is a container (`Array` or `Object`),
    /// returning `true`; scalars carry no inline source handle (ADR-0030) and
    /// return `false`.
    #[doc(hidden)]
    #[inline]
    pub fn set_source(&mut self, src: alloc::rc::Rc<NodeSource>) -> bool {
        match self {
            Self::Array(arr) => {
                arr.set_source(src);
                true
            }
            Self::Object(obj) => {
                obj.set_source(src);
                true
            }
            _ => false,
        }
    }

    /// Attaches `src` to a container value and returns `self` (no-op on
    /// scalars).
    #[doc(hidden)]
    #[inline]
    pub fn with_source(mut self, src: alloc::rc::Rc<NodeSource>) -> Self {
        let _ = self.set_source(src);
        self
    }

    /// Clears any source handle carried beside this container value (no-op on
    /// scalars).
    #[doc(hidden)]
    #[inline]
    pub fn clear_source(&mut self) {
        match self {
            Self::Array(arr) => arr.clear_source(),
            Self::Object(obj) => obj.clear_source(),
            _ => {}
        }
    }

    /// Convert to an array reference, if possible: the array's elements
    /// (a window on its storage since #6659, so a slice, not a `Vec`).
    pub fn as_array(&self) -> Option<&[Self]> {
        match self {
            Self::Array(arr) => Some(arr),
            _ => None,
        }
    }

    /// Convert to a mutable array reference, if possible.
    ///
    /// A copy-on-write point (#2999): on a shared array this is where the
    /// copy happens, attributed to this method's caller. The guard derefs to
    /// the array's own `Vec` and writes its length back into the array's
    /// window when it drops ([`ArrayOf::make_vec`]).
    #[cfg_attr(any(test, feature = "share-stats"), track_caller)]
    pub fn as_array_mut(&mut self) -> Option<ArrayVecMut<'_, Self>> {
        match self {
            Self::Array(arr) => Some(arr.make_vec()),
            _ => None,
        }
    }

    /// Convert to an object reference, if possible: the collapsed view, a
    /// [`FieldMap`] (an `IndexMap` before #7260, with the same API).
    pub fn as_object(&self) -> Option<&FieldMap<Self>> {
        match self {
            Self::Object(obj) => Some(obj),
            _ => None,
        }
    }

    /// Convert to a mutable object reference, if possible.
    ///
    /// Hands out the [`ObjectMap`] itself, not its [`FieldMap`] (#1344), so the
    /// copy-on-write point (#2999) is the first mutator called on it -- not
    /// this method, which writes nothing -- and `share-stats` attributes the
    /// copy to that call. The mutators that keep a repeated key's earlier
    /// entries in step are inherent methods of [`ObjectMapOf`]; a raw
    /// `&mut FieldMap` borrow (`DerefMut`) collapses them first.
    pub fn as_object_mut(&mut self) -> Option<&mut ObjectMap> {
        match self {
            Self::Object(obj) => Some(obj),
            _ => None,
        }
    }

    /// Get the length of this value.
    /// - null: 0
    /// - string: UTF-8 codepoint count
    /// - array: element count
    /// - object: key count
    /// - other: error (returns None)
    pub fn length(&self) -> Option<usize> {
        match self {
            Self::Null | Self::SpelledScalar(ScalarKind::Null, _) => Some(0),
            Self::String(s) => Some(s.chars().count()),
            Self::Array(arr) => Some(arr.len()),
            Self::Object(obj) => Some(obj.occurrence_len()),
            _ => None,
        }
    }

    /// Whether this tree is shallow enough to hand to a printer, reported as
    /// an [`EvalError`] rather than a panic (#3009).
    ///
    /// Exactly [`JqValue::try_from_owned`](super::lazy::JqValue::try_from_owned)'s
    /// depth contract with the rebuild removed: a node at depth `d` fails
    /// iff `d >= MAX_VALUE_TREE_DEPTH`, tested *before* descending into it,
    /// reporting the shared [`nesting_depth_exceeded_message`]. That equality
    /// is the whole point and is pinned by
    /// `check_tree_depth_matches_try_from_owned_3009` in `lazy.rs`, next to
    /// the function it has to agree with.
    ///
    /// `jq_runner.rs`'s output path used to run this before any byte was written, so an over-deep
    /// value built by an ordinary recursive `def` produced *nothing* on stdout (exit 5, clean
    /// diagnostic): a depth check inside the writer cannot deliver that, since by the time it fires
    /// 384 levels of `[` have been flushed. #5554 retired that for the jq conventions, whose writers
    /// stop at jq's print depth and print such a value as jq does; the identity route still calls
    /// this on a document-derived input.
    ///
    /// Allocation-free, which is what makes it an acceptable stand-in: it
    /// walks the tree it was handed and builds nothing, where the conversion
    /// it replaces freed and re-allocated every container it visited.
    ///
    /// `#[doc(hidden)]`: `pub`, not `pub(crate)`, only because
    /// `src/bin/succinctly/*` compiles as a separate crate from this library
    /// and needs to reach this from the output path (`pub(crate)` cannot
    /// cross that boundary) -- not intended as public library API, the same
    /// reason [`crate::jq::eval_generic::path_context_pipe_streams_cursors`]
    /// is `#[doc(hidden)]` too.
    #[doc(hidden)]
    pub fn check_tree_depth(&self) -> Result<(), EvalError> {
        self.check_tree_depth_at(0)
    }

    fn check_tree_depth_at(&self, depth: usize) -> Result<(), EvalError> {
        check_value_tree_depth(depth)?;
        match self {
            // Children in document order, so the node this reports on is the
            // same one `try_from_owned`'s short-circuiting `collect` would
            // have stopped at. The message is depth-only, so this cannot
            // change *what* is reported -- it keeps the two walks
            // step-for-step comparable for anyone checking the claim above.
            Self::Array(arr) => {
                for v in arr {
                    v.check_tree_depth_at(depth + 1)?;
                }
            }
            Self::Object(obj) => {
                for (_, v) in obj {
                    v.check_tree_depth_at(depth + 1)?;
                }
            }
            // Listed rather than wildcarded: a future container-shaped
            // variant must fail to compile here instead of silently
            // reporting a deep tree as shallow.
            Self::Null
            | Self::Bool(_)
            | Self::Int(_)
            | Self::Float(_)
            | Self::NumberLiteral(..)
            | Self::SpelledScalar(..)
            | Self::String(_) => {}
        }
        Ok(())
    }

    /// Format this value as JSON string.
    ///
    /// Panics past [`MAX_VALUE_TREE_DEPTH`] levels of nesting (#1005) — see
    /// that constant's own doc comment for why. Needed because a value
    /// `reduce`/`foreach`/`while`/`until`/`repeat` build up at
    /// query-evaluation time bypasses #998's document-input guards
    /// entirely: no adversarial document is involved, only enough loop
    /// iterations to grow the accumulator past the limit.
    pub fn to_json(&self) -> String {
        self.to_json_at_depth(
            0,
            true,
            push_number_jq_compat,
            jq_bare_float_display,
            infinite_float_preview_text,
            push_printed_nan,
        )
    }

    /// [`to_json`](Self::to_json) for a value that is about to be **re-read
    /// as a document** rather than printed: identical, except a bare
    /// non-finite `Float` is written as the reindex bridge's own tokens
    /// (`NAN_SENTINEL`, `overflow_literal`) instead of the `null`/`DBL_MAX`
    /// text jq's printer substitutes (#2877).
    ///
    /// Used by the materializing input path (`jq_runner.rs`'s
    /// `evaluate_input_streaming`, behind `--slurp` and `--seq`), which
    /// serializes each already-decoded input value and indexes the text
    /// again for the cursor evaluator. Until #2877 no JSON input could put
    /// a bare NaN or infinity into that value -- every document number was
    /// a `NumberLiteral` or degraded to `null` -- so `to_json`'s printer
    /// substitutions were never a round-trip concern there. A document
    /// `nan` is a real number in jq (`type` is `"number"`, `isnan` is
    /// `true`), and through `to_json` it came back as an actual `null`;
    /// `Infinity` came back as the *literal* `1.7976931348623157e+308`,
    /// which the final formatter then spelled `…E+308` where jq, printing
    /// a computed infinity, writes `…e+308`. Indexed as bridge text
    /// ([`input_bridge_doc`](Self::input_bridge_doc)), both tokens decode
    /// back to the bare `Float` (`JsonNumber::bridge_value`, #3034), so every
    /// reader downstream sees what `input`/`inputs` (which never round-trip)
    /// already saw.
    ///
    /// [`to_json_for_reindex`](Self::to_json_for_reindex) also preserves
    /// non-NaN number literals at any length. This path uses input-bridge
    /// float and NaN conventions; the reindex bridge uses its own tokens.
    ///
    /// `--preserve-input`'s sibling [`to_json_jq_preserve`](Self::to_json_jq_preserve)
    /// deliberately keeps the printer's `null`: under that convention the
    /// final printer echoes a number's raw bytes verbatim, and a sentinel
    /// would come out as `9e999e999`.
    pub fn to_json_input_bridge(&self) -> String {
        self.to_json_at_depth(
            0,
            false,
            push_input_bridge_literal_text,
            jq_bare_float_display,
            overflow_literal_text,
            push_nan_instance_token,
        )
    }

    /// The `--preserve-input`-aware sibling of [`to_json`](Self::to_json):
    /// identical except a finite `NumberLiteral` echoes its source spelling
    /// verbatim instead of jq's own reformatting (#2852).
    ///
    /// Used by the non-lazy evaluator's own input-side reindex round-trip
    /// (`jq_runner.rs`'s `evaluate_input_streaming`, needed for `--slurp`
    /// and any query using `input`/`inputs`): before this fix, that
    /// round-trip always called plain [`to_json`](Self::to_json), silently
    /// reformatting every number in the outer input document regardless of
    /// `--preserve-input` -- a document read via the `input`/`inputs`
    /// builtin themselves was unaffected (they resolve from an
    /// already-materialized queue, never round-tripping through either
    /// `to_json` variant), only the one input value this function's own
    /// caller receives directly.
    pub fn to_json_jq_preserve(&self) -> String {
        self.to_json_at_depth(
            0,
            true,
            crate::jq::stream::push_real_output_finite_literal,
            jq_bare_float_display,
            infinite_float_preview_text,
            push_printed_nan,
        )
    }

    /// Go's `strconv` text for a computed non-finite float: `+Inf`, `-Inf`, `NaN` (#6867).
    #[must_use]
    pub fn go_non_finite_float_text(f: f64) -> &'static str {
        if f.is_nan() {
            "NaN"
        } else if f.is_sign_negative() {
            "-Inf"
        } else {
            "+Inf"
        }
    }

    /// The error real yq's JSON encoder raises for the first non-finite number this value holds,
    /// in the order it writes them, or `None` if there is none (#6867, #6887).
    ///
    /// yq wraps the failure once per node on the way up, the number's own node included, so the
    /// `json: error calling MarshalJSON ...` prefix repeats `depth + 1` times (`1 / 0` once,
    /// `[1 / 0]` twice, `{"a": [0 / 0]}` three times; v4.53.3). A computed number fails in
    /// `encoding/json` (`json: unsupported value: +Inf`); a document `.inf`/`.nan` scalar fails
    /// earlier, parsing its own text (`strconv.ParseFloat: parsing ".inf": invalid syntax`).
    ///
    /// The one definition: the CLI's `-o=json` writer, `to_json` and `@json` all answer from it, and
    /// `to_json_yq` itself stays the infallible text for the paths that only stringify.
    /// `sort_keys` is the order the writer visits a mapping's entries in.
    #[must_use]
    pub fn yq_non_finite_json_error(&self, sort_keys: bool) -> Option<String> {
        const WRAP: &str = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
        fn cause(value: &OwnedValue) -> Option<String> {
            match value {
                OwnedValue::Float(f) if !f.is_finite() => Some(format!(
                    "json: unsupported value: {}",
                    OwnedValue::go_non_finite_float_text(*f)
                )),
                OwnedValue::NumberLiteral(_, literal)
                    if crate::yaml::NONFINITE_LITERALS.contains(&&**literal) =>
                {
                    Some(format!(
                        "strconv.ParseFloat: parsing \"{literal}\": invalid syntax"
                    ))
                }
                _ => None,
            }
        }
        fn walk(value: &OwnedValue, sort_keys: bool, depth: usize) -> Option<(String, usize)> {
            assert_value_tree_depth(depth);
            match value {
                OwnedValue::Array(items) => {
                    items.iter().find_map(|v| walk(v, sort_keys, depth + 1))
                }
                OwnedValue::Object(map) if sort_keys => {
                    let mut entries: Vec<_> = map.occurrences().collect();
                    crate::util::sort::sort_slice_by(&mut entries, |a, b| a.0.cmp(b.0));
                    entries
                        .into_iter()
                        .find_map(|(_, v)| walk(v, sort_keys, depth + 1))
                }
                OwnedValue::Object(map) => map
                    .occurrences()
                    .find_map(|(_, v)| walk(v, sort_keys, depth + 1)),
                _ => cause(value).map(|c| (c, depth)),
            }
        }
        let (cause, depth) = walk(self, sort_keys, 0)?;
        Some(format!("{}{cause}", WRAP.repeat(depth + 1)))
    }

    /// The yq-mode sibling of [`to_json`](Self::to_json) (#1030): identical
    /// except a finite `NumberLiteral` echoes its document-sourced spelling
    /// verbatim rather than being reformatted per jq's own rules -- real yq
    /// preserves scientific-notation literals byte-for-byte regardless of
    /// magnitude or query shape (#1008, confirmed empirically against the
    /// pinned oracle). Used by `@json`'s yq-mode branch and by string
    /// interpolation's container arm (`owned_to_string`), both of which need
    /// this same literal-preserving JSON text, not [`to_json`](Self::to_json)'s
    /// jq-normalized one.
    ///
    /// A plain `Float` takes yq's computed-float spelling (`format_float_yq`):
    /// a whole number keeps its decimal point (#953 -- unlike jq, which
    /// happily prints `1.0` as `1` in JSON, matching real jq's own `tojson`,
    /// yq must not: `1.0` and `1` are different YAML types, and dropping the
    /// point on a round trip changes it, #169's own reasoning), and a
    /// magnitude past yq's threshold goes scientific (`(1e10*2) | tojson`
    /// is `2e+10` in real yq). The threshold used to be unreachable from
    /// here -- `tojson` reached this function only after a reindex round
    /// trip that had already baked the computed value into a `NumberLiteral`
    /// spelled `2e+10`, which the literal arm then echoed -- and became
    /// load-bearing once #2902 made that round trip hand back a bare `Float`.
    /// The i64-overflow decimal integer scalar this used to spell out in
    /// full (`resolve_plain` classifies it `!!float`; real yq's `-o json`
    /// gives `100...0.0`, not `1e+20`, confirmed live) still does, because
    /// #2438 records it as a `NumberLiteral` at the document boundary
    /// ([`from_document_float`](Self::from_document_float)) and the literal
    /// arm echoes that.
    ///
    /// #2874 deliberately left this family *outside* a
    /// [`JsonConvention`](crate::jq::document::JsonConvention)-keyed
    /// mapping, even though the three variants line up with the three
    /// wrappers by name: [`to_json_at_depth`](Self::to_json_at_depth)
    /// hardcodes `write_json_body_jq` escaping for all three, so this
    /// function is really "`Preserve` numbers + **jq** escaping", which
    /// `JsonConvention::Preserve` does not mean
    /// (`uses_jq_escape_table()` is `false` there). Keying the family on the
    /// enum would assert an equivalence that does not hold. Whether yq mode
    /// *should* escape `@json`/interpolation output through yq's own table
    /// here is a real, separate question with its own oracle probe to run
    /// against yq v4.53.3 -- not something to decide by refactor.
    pub(crate) fn to_json_yq(&self) -> String {
        self.to_json_at_depth(
            0,
            false,
            crate::jq::stream::push_yq_json_finite_literal,
            crate::yaml::format_float_yq,
            yq_infinite_float_json_text,
            push_printed_nan,
        )
    }

    /// `finite_literal` formats a `NumberLiteral`'s source text, and
    /// `float_fmt` a plain `Float`'s -- jq's [`format_number_jq_compat`]/bare
    /// `Display` for [`to_json`](Self::to_json), or a verbatim echo/
    /// decimal-point-preserving format for [`to_json_yq`](Self::to_json_yq)
    /// -- mirroring the same fork
    /// [`stream::stream_owned_value_json_with`](crate::jq::stream) already
    /// threads through for the M2 streaming path (#1008), so this doesn't
    /// grow a third hand-copied jq/yq-formatting branch.
    ///
    /// `infinite_fmt` is the analogous fork for a computed (non-`NaN`)
    /// Infinity (#1087): jq mode renders `DBL_MAX` text
    /// ([`infinite_float_preview_text`]), matching real jq's own `1.7976...e+308`
    /// rather than substituting `null` (RFC 8259 forbids the literal
    /// `Infinity`, but a finite-magnitude stand-in is representable). `NaN`
    /// has no such stand-in and stays `null` unconditionally in both modes.
    /// Real yq's Go `encoding/json` refuses to marshal an infinity at all and errors;
    /// `to_json_yq` still writes the `null` substitution, because it builds text for
    /// stringifying and indexing as well as for output, and the CLI's own JSON writer is what
    /// refuses the value (#6867).
    ///
    /// `jq_printer` is jq's writer, which prints anything more than
    /// [`JQ_MAX_PRINT_DEPTH`] levels down as [`SKIPPED_TOO_DEEP`] (#5497); the yq writer
    /// and the reindex bridge, which must keep the whole value, do not.
    ///
    /// The text is appended to one buffer by [`write_json_at_depth`](Self::write_json_at_depth)
    /// (#5549); `tojson`, `tostring` and every printer fork above go through here.
    /// `finite_literal` and `nan_fmt` append their text to that buffer too, so a number costs no
    /// `String` of its own (#5594).
    fn to_json_at_depth(
        &self,
        depth: usize,
        jq_printer: bool,
        finite_literal: fn(&mut String, &str, bool),
        float_fmt: fn(f64) -> String,
        infinite_fmt: fn(bool) -> &'static str,
        nan_fmt: fn(&mut String, f64),
    ) -> String {
        let mut out = String::new();
        self.write_json_at_depth(
            &mut out,
            depth,
            jq_printer,
            finite_literal,
            float_fmt,
            infinite_fmt,
            nan_fmt,
        );
        out
    }

    /// [`to_json_at_depth`](Self::to_json_at_depth)'s text, appended to `out` in one pass (#5549).
    ///
    /// The previous form built a `String` per node and joined them, so every level of nesting
    /// copied everything below it again, and every object member paid a `format!`. The bytes are
    /// the same as that form wrote; `printer_text_matches_the_nested_form_5549` compares the two
    /// on every value shape, under every convention a caller passes.
    #[allow(clippy::too_many_arguments)] // STYLE-0004: the nested form it replaced takes the same
                                         // convention parameters and threads them through the
                                         // recursion unchanged; the two stay comparable line by line.
    fn write_json_at_depth(
        &self,
        out: &mut String,
        depth: usize,
        jq_printer: bool,
        finite_literal: fn(&mut String, &str, bool),
        float_fmt: fn(f64) -> String,
        infinite_fmt: fn(bool) -> &'static str,
        nan_fmt: fn(&mut String, f64),
    ) {
        use core::fmt::Write;
        if jq_printer && depth > JQ_MAX_PRINT_DEPTH {
            out.push_str(SKIPPED_TOO_DEEP);
            return;
        }
        assert_value_tree_depth(depth);
        match self {
            Self::SpelledScalar(kind, _) => {
                kind.canonical().write_json_at_depth(
                    out,
                    depth,
                    jq_printer,
                    finite_literal,
                    float_fmt,
                    infinite_fmt,
                    nan_fmt,
                );
            }
            Self::Null => out.push_str("null"),
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            Self::Int(n) => {
                // Writing into a `String` is infallible.
                let _ = write!(out, "{n}");
            }
            Self::Float(f) => {
                if f.is_nan() {
                    // See the nested form's comment: `null` for output, the bridge token for
                    // `to_json_input_bridge` (#2877); a computed NaN goes in canonical (#3309).
                    nan_fmt(out, f64::NAN);
                } else if f.is_infinite() {
                    out.push_str(infinite_fmt(f.is_sign_negative()));
                } else {
                    out.push_str(&float_fmt(*f));
                }
            }
            Self::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => nan_fmt(out, *f),
            // A parsed infinity (#7469) is written as a computed one is: `DBL_MAX`'s text for
            // output, the bridge's infinity token for a bridge, which a finite literal of that
            // text must not become.
            Self::NumberLiteral(NumberRepr::Float(f), literal)
                if f.is_infinite()
                    && (crate::yaml::nonfinite_literal_index(literal).is_some()
                        || is_parsed_infinity(*f, literal)) =>
            {
                out.push_str(infinite_fmt(f.is_sign_negative()));
            }
            Self::NumberLiteral(repr, literal) => {
                finite_literal(out, literal, repr.is_float());
            }
            Self::String(s) => {
                out.push('"');
                let _ = write_json_body_jq(out, s);
                out.push('"');
            }
            Self::Array(arr) => {
                out.push('[');
                for (i, v) in arr.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write_json_at_depth(
                        out,
                        depth + 1,
                        jq_printer,
                        finite_literal,
                        float_fmt,
                        infinite_fmt,
                        nan_fmt,
                    );
                }
                out.push(']');
            }
            Self::Object(obj) => {
                out.push('{');
                for (i, (k, v)) in obj.occurrences().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    out.push('"');
                    let _ = write_json_body_jq(out, k);
                    out.push_str("\":");
                    v.write_json_at_depth(
                        out,
                        depth + 1,
                        jq_printer,
                        finite_literal,
                        float_fmt,
                        infinite_fmt,
                        nan_fmt,
                    );
                }
                out.push('}');
            }
        }
    }

    /// The per-node `String` form [`write_json_at_depth`](Self::write_json_at_depth) replaced
    /// (#5549), kept as the oracle `printer_text_matches_the_nested_form_5549` checks it against.
    #[cfg(test)]
    fn to_json_nested_at_depth(
        &self,
        depth: usize,
        jq_printer: bool,
        finite_literal: fn(&[u8], bool) -> String,
        float_fmt: fn(f64) -> String,
        infinite_fmt: fn(bool) -> &'static str,
        nan_fmt: fn(f64) -> String,
    ) -> String {
        if jq_printer && depth > JQ_MAX_PRINT_DEPTH {
            return SKIPPED_TOO_DEEP.into();
        }
        assert_value_tree_depth(depth);
        match self {
            Self::SpelledScalar(kind, _) => kind.canonical().to_json_nested_at_depth(
                depth,
                jq_printer,
                finite_literal,
                float_fmt,
                infinite_fmt,
                nan_fmt,
            ),
            Self::Null => "null".into(),
            Self::Bool(true) => "true".into(),
            Self::Bool(false) => "false".into(),
            Self::Int(n) => format!("{n}"),
            Self::Float(f) => {
                if f.is_nan() {
                    // JSON doesn't support NaN: `"null"` for output, the
                    // bridge token for `to_json_input_bridge` (#2877). A
                    // computed NaN has no instance, whatever payload
                    // arithmetic left in it (#3309), so it goes in canonical.
                    nan_fmt(f64::NAN)
                } else if f.is_infinite() {
                    infinite_fmt(f.is_sign_negative()).into()
                } else {
                    float_fmt(*f)
                }
            }
            // A parsed NaN (#3309) prints as a computed one does. The input
            // bridge's `nan_fmt` writes its instance into the token, so a
            // `--slurp` of `NaN` still has `.[0] == .[0]`.
            Self::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => nan_fmt(*f),
            // A document `.inf` is no JSON number text: yq's encoder rejects it, and
            // this prints what the bare infinity did before the spelling was kept (#1071).
            Self::NumberLiteral(NumberRepr::Float(f), literal)
                if f.is_infinite() && crate::yaml::nonfinite_literal_index(literal).is_some() =>
            {
                infinite_fmt(f.is_sign_negative()).into()
            }
            // An infinite `NumberLiteral` reaching here is always a genuine
            // document literal, which still has its own source text to
            // fall back to -- `1e400 | .` (identity, no computation) echoes
            // jq's mantissa-preserving `1E+400`, not `DBL_MAX` text,
            // confirmed live against jq 1.7.1 (#1087). The reindex bridge's
            // own computed-Infinity sentinel can never reach this arm: it's
            // intercepted during reparse by `from_number_bytes`'s
            // `is_infinity_sentinel` check (#1083/#1087, mirroring
            // `is_nan_sentinel`'s sibling interception) and becomes a plain
            // `Self::Float` above instead, before it can ever masquerade as
            // a `NumberLiteral`. `finite_literal` already handles a genuine
            // overflow literal correctly in both modes despite its name:
            // jq's `format_number_jq_compat` special-cases a non-finite
            // input via `format_overflow_literal_mantissa` rather than
            // assuming finiteness, and yq's `real_output_finite_literal`
            // echoes raw text verbatim regardless of the parsed value.
            Self::NumberLiteral(repr, literal) => {
                finite_literal(literal.as_bytes(), repr.is_float())
            }
            Self::String(s) => format!("\"{}\"", escape_json_body(write_json_body_jq, s)),
            Self::Array(arr) => {
                let elements: Vec<String> = arr
                    .iter()
                    .map(|v| {
                        v.to_json_nested_at_depth(
                            depth + 1,
                            jq_printer,
                            finite_literal,
                            float_fmt,
                            infinite_fmt,
                            nan_fmt,
                        )
                    })
                    .collect();
                format!("[{}]", elements.join(","))
            }
            Self::Object(obj) => {
                let entries: Vec<String> = obj
                    .occurrences()
                    .map(|(k, v)| {
                        format!(
                            "\"{}\":{}",
                            escape_json_body(write_json_body_jq, k),
                            v.to_json_nested_at_depth(
                                depth + 1,
                                jq_printer,
                                finite_literal,
                                float_fmt,
                                infinite_fmt,
                                nan_fmt
                            )
                        )
                    })
                    .collect();
                format!("{{{}}}", entries.join(","))
            }
        }
    }

    /// Serialize this value as JSON for `eval_generic`'s cursor-reindexing
    /// bridge, preserving ±Infinity via a self-overflowing literal
    /// (`1e999`/`-1e999`) and NaN via a reserved internal sentinel instead
    /// of [`to_json`](Self::to_json)'s `"null"` substitution.
    ///
    /// `to_json()`'s "null" is correct for actual JSON *output* (RFC 8259
    /// forbids Infinity/NaN), but wrong for this purely-internal round-trip:
    /// it silently destroys the NaN/Infinity information
    /// `numeric_display_string()` (in `src/jq/eval.rs`) needs downstream once
    /// the bridge re-parses this text and hands the cursor to the full
    /// evaluator (#561, #472).
    ///
    /// A plain (non-`NumberLiteral`) finite `Float` is written as the
    /// bridge-only token `crate::json::validate::computed_float_token`
    /// (#2902) -- see that function's own doc comment for why a token
    /// rather than a display formatter, and the pre-#2902 bug it replaces.
    /// Read back through [`reindexed`](Self::reindexed)'s index, it decodes
    /// to a bare `Float` again (`JsonNumber::bridge_value`,
    /// [`from_json_number`](Self::from_json_number)). A **document** float with no
    /// preserved literal (an i64-overflow YAML scalar) still keeps the full
    /// decimal spelling real yq gives *it* because its provenance is
    /// recorded upstream, at [`from_document_float`](Self::from_document_float),
    /// as a `NumberLiteral` that echoes verbatim below.
    /// Returns [`EvalError`] rather than panicking past
    /// [`MAX_VALUE_TREE_DEPTH`] (#3261) -- see this function's own private
    /// `to_json_for_reindex_at_depth`, which checks depth once per node in
    /// the same pass that builds the text, rather than a separate
    /// pre-flight walk.
    pub fn to_json_for_reindex<S: EvalSemantics>(&self) -> Result<String, EvalError> {
        let mut out = String::new();
        let mut facts = BridgeFacts::default();
        self.write_json_for_reindex::<S, false>(
            &mut out,
            0,
            &mut ReindexBudget::unlimited(),
            &mut facts,
        )
        .map_err(WriteHalt::into_error)?;
        Ok(out)
    }

    /// [`to_json_for_reindex`](Self::to_json_for_reindex) plus what its mappings hold beyond that
    /// text ([`BridgeFacts`]).
    ///
    /// When `FORCE_TRACK` is `false`, tracking is compile-time gated on `S::TAG == EvalTag::Yq` so
    /// `jq` mode pays zero overhead; `reindexed_without_provenance` sets `FORCE_TRACK = true`
    /// because `yq_runner` invokes it with `S = JqSemantics`.
    fn to_json_for_reindex_with_facts<S: EvalSemantics, const FORCE_TRACK: bool>(
        &self,
    ) -> Result<(String, BridgeFacts), EvalError> {
        let mut out = String::new();
        let mut facts = BridgeFacts::default();
        self.write_json_for_reindex::<S, FORCE_TRACK>(
            &mut out,
            0,
            &mut ReindexBudget::unlimited(),
            &mut facts,
        )
        .map_err(WriteHalt::into_error)?;
        Ok((out, facts))
    }

    /// [`to_json_for_reindex`](Self::to_json_for_reindex) within `budget` (#7946): `Ok(None)`
    /// when the text passed one of the budget's limits and its `over` answered `None`, which stops the
    /// write there.
    fn to_json_for_reindex_within<S: EvalSemantics>(
        &self,
        budget: &mut ReindexBudget<'_>,
    ) -> Result<Option<(String, BridgeFacts)>, EvalError> {
        let mut out = String::new();
        let mut facts = BridgeFacts::default();
        match self.write_json_for_reindex::<S, false>(&mut out, 0, budget, &mut facts) {
            Ok(()) => Ok(Some((out, facts))),
            Err(WriteHalt::Budget) => Ok(None),
            Err(WriteHalt::Error(error)) => Err(error),
        }
    }

    /// [`to_json_for_reindex`](Self::to_json_for_reindex)'s text, appended to
    /// `out` in one pass (#3479).
    ///
    /// The previous form built a `String` per node and joined them, so every
    /// level of nesting copied everything below it again, and the reindex
    /// bridge pays this on every call (`-R` makes one per line, on documents
    /// of a few hundred bytes, where the allocations are the whole cost). The
    /// bytes are the same as that form wrote; `reindex_text_matches_the_nested_form_3479`
    /// compares the two on every value shape.
    ///
    /// `budget` is asked at each container once the text is longer than its limit (#7946);
    /// below it the cost is that one compare.
    fn write_json_for_reindex<S: EvalSemantics, const FORCE_TRACK: bool>(
        &self,
        out: &mut String,
        depth: usize,
        budget: &mut ReindexBudget<'_>,
        facts: &mut BridgeFacts,
    ) -> Result<(), WriteHalt> {
        use core::fmt::Write;
        check_value_tree_depth(depth)?;
        match self {
            Self::Null => out.push_str("null"),
            // #9106: a document null keeps its YAML spelling through the bridge. Only yq mode builds
            // one, so the text jq mode writes does not change.
            Self::SpelledScalar(kind, text) => {
                out.push_str(
                    crate::json::validate::scalar_spelling_token(*kind, text)
                        .unwrap_or_else(|| kind.canonical_text()),
                );
            }
            Self::Bool(true) => out.push_str("true"),
            Self::Bool(false) => out.push_str("false"),
            // #6275: in jq's number model a bare `Int` is a computed double, which the bridge's
            // reader must not hand back as a literal (a `NumberLiteral` of the same digits
            // compares exactly where a computed number compares as a double). It crosses as
            // `computed_int_token` and reads back as a bare `Int`, as a bare `Float` does with
            // its own token (#2902). Past `2^53` `range`'s exact walk keeps its digits.
            Self::Int(n) if bridge_keeps_int_computed::<S>(*n) => {
                crate::json::validate::write_computed_int_token(out, *n);
            }
            Self::Int(n) => {
                // Writing into a `String` is infallible.
                let _ = write!(out, "{n}");
            }
            Self::String(s) => {
                out.push('"');
                let _ = write_json_body_jq(out, s);
                out.push('"');
            }
            Self::Float(f) if f.is_nan() => out.push_str(NAN_SENTINEL),
            // A document `.inf`/`.NaN` keeps its spelling through the bridge (#1071).
            Self::NumberLiteral(NumberRepr::Float(_), literal)
                if crate::yaml::nonfinite_literal_index(literal).is_some() =>
            {
                out.push_str(&nonfinite_literal_bridge_token(literal));
            }
            // A parsed NaN keeps its instance through the bridge (#3309).
            Self::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => {
                push_nan_instance_token(out, *f);
            }
            Self::Float(f) if f.is_infinite() => out.push_str(overflow_literal(*f)),
            // #2802: a spelled integer (`0x1f`, `0o17`, `01`, `+5`) is no number text the bridge's
            // reader keeps, so it crosses as the spelling token. The yq runner writes its DOM
            // routes in jq's number model but reads them as yq, so that model only keeps what its
            // own reader already reads back as itself (the lenient `007`, but not a `+5`, whose
            // sign the reader peels).
            // #6927: a zero-padded `08` is an integer here and a float to the text alone.
            Self::NumberLiteral(NumberRepr::Int(_), literal)
                if S::TAG == EvalTag::Yq && crate::yaml::is_zero_padded_with_8_or_9(literal) =>
            {
                out.push_str(&crate::json::validate::int_spelling_token(literal));
            }
            Self::NumberLiteral(NumberRepr::Int(_), literal)
                if crate::yaml::is_spelled_int(literal)
                    && (S::TAG == EvalTag::Yq
                        || literal.starts_with('+')
                        || !crate::json::validate::number_span_decodes(literal.as_bytes())) =>
            {
                out.push_str(&crate::json::validate::spelling_token(literal));
            }
            // #6958: an underscored float (`!!float 1_0.5`, `1_000`) crosses under the float token:
            // its text alone reads as an integer, or as no number at all.
            Self::NumberLiteral(NumberRepr::Float(_), literal)
                if crate::yaml::is_underscored_float(literal) =>
            {
                out.push_str(&crate::json::validate::float_spelling_token(literal));
            }
            // #1356: and a spelled float (`+2.0`, `2.`, `1.e5`, `+1e5`). In jq's number model the
            // reader keeps a lenient `.5` or `007.5` itself, but peels a `+` and completes a
            // trailing dot, so those two cross as the token.
            Self::NumberLiteral(NumberRepr::Float(_), literal)
                if crate::yaml::is_spelled_float(literal)
                    && (S::TAG == EvalTag::Yq
                        || literal.starts_with('+')
                        || literal.ends_with('.')
                        || literal.contains(".e")
                        || literal.contains(".E")) =>
            {
                out.push_str(&crate::json::validate::spelling_token(literal));
            }
            // The bridge must keep the source literal at every length.
            Self::NumberLiteral(_, literal) => out.push_str(literal),
            Self::Array(arr) => {
                if out.len() > budget.limit {
                    budget.passed(out.len())?;
                }
                out.push('[');
                for (i, v) in arr.iter().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    v.write_json_for_reindex::<S, FORCE_TRACK>(out, depth + 1, budget, facts)?;
                }
                out.push(']');
            }
            Self::Object(obj) => {
                if out.len() > budget.limit {
                    budget.passed(out.len())?;
                }
                if (S::TAG == EvalTag::Yq || FORCE_TRACK) && obj.has_copied_merge() {
                    facts.copied_merges.push(out.len());
                }
                out.push('{');
                let notes = (S::TAG == EvalTag::Yq || FORCE_TRACK)
                    .then(|| obj.key_notes())
                    .flatten();
                // Only a repeated key needs the notes listed by position.
                let listed = match notes {
                    Some(_) if obj.has_shadows() => obj.occurrence_notes(),
                    _ => Vec::new(),
                };
                for (i, (k, v)) in obj.occurrences().enumerate() {
                    if i > 0 {
                        out.push(',');
                    }
                    if let Some(notes) = notes {
                        let note = match listed.get(i) {
                            Some(note) => *note,
                            None => notes.live(k),
                        };
                        facts.key_notes.push(out.len(), k, note);
                    } else {
                        // At each member: the value of the one before may have noted keys.
                        facts.key_notes.interrupt();
                    }
                    out.push('"');
                    let _ = write_json_body_jq(out, k);
                    out.push_str("\":");
                    v.write_json_for_reindex::<S, FORCE_TRACK>(out, depth + 1, budget, facts)?;
                }
                out.push('}');
            }
            // A bare finite `Float` is a *computed* value and is written as
            // the bridge-only token `computed_float_token` decodes (#2902);
            // see `to_json_for_reindex_at_depth`, the nested form this
            // replaced, for why. Every other variant is handled above.
            other => other.write_json_at_depth(
                out,
                depth,
                false,
                push_number_jq_compat,
                crate::json::validate::computed_float_token,
                infinite_float_preview_text,
                push_printed_nan,
            ),
        }
        Ok(())
    }

    /// Reports [`EvalError`] rather than panicking past
    /// [`MAX_VALUE_TREE_DEPTH`] levels of nesting (#1005, made catchable by
    /// #3261) — see that constant's own doc comment for why, and
    /// [`to_json_at_depth`](Self::to_json_at_depth), which this mirrors but
    /// does not delegate the depth check to: `to_json_at_depth` still
    /// panics (#1005's original CLI-output-boundary contract, unchanged),
    /// so the `other` fallback arm below re-validates via
    /// `check_value_tree_depth` first rather than calling it directly.
    /// This function's own callers (`reduce`/`foreach`/etc.'s per-iteration
    /// reindex bridge) are exactly the ones that grow a value one level
    /// deeper per loop iteration with no adversarial document involved, so
    /// it needs the same guard [`to_json`](Self::to_json) does.
    #[cfg(test)]
    fn to_json_for_reindex_at_depth<S: EvalSemantics>(
        &self,
        depth: usize,
    ) -> Result<String, EvalError> {
        check_value_tree_depth(depth)?;
        Ok(match self {
            Self::Float(f) if f.is_nan() => NAN_SENTINEL.to_string(),
            Self::NumberLiteral(NumberRepr::Float(_), literal)
                if crate::yaml::nonfinite_literal_index(literal).is_some() =>
            {
                nonfinite_literal_bridge_token(literal)
            }
            // A parsed NaN keeps its instance through the bridge (#3309).
            Self::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => nan_instance_token(*f),
            Self::Float(f) if f.is_infinite() => overflow_literal(*f).to_string(),
            // #6275: a computed integer crosses as its token (see `write_json_for_reindex`).
            Self::Int(n) if bridge_keeps_int_computed::<S>(*n) => {
                crate::json::validate::computed_int_token(*n)
            }
            // The bridge must keep the source literal at every length.
            Self::NumberLiteral(_, literal) => literal.to_string(),
            Self::Array(arr) => {
                let elements: Vec<String> = arr
                    .iter()
                    .map(|v| v.to_json_for_reindex_at_depth::<S>(depth + 1))
                    .collect::<Result<Vec<String>, EvalError>>()?;
                format!("[{}]", elements.join(","))
            }
            Self::Object(obj) => {
                let entries: Vec<String> = obj
                    .occurrences()
                    .map(|(k, v)| {
                        Ok(format!(
                            "\"{}\":{}",
                            escape_json_body(write_json_body_jq, k),
                            v.to_json_for_reindex_at_depth::<S>(depth + 1)?
                        ))
                    })
                    .collect::<Result<Vec<String>, EvalError>>()?;
                format!("{{{}}}", entries.join(","))
            }
            // A bare finite `Float` is a *computed* value (or a tag-forced
            // document float that never had a decimal spelling, #1176/#2438)
            // and must come back out of the reparse as a bare `Float` again,
            // so it is written as the bridge-only token
            // `computed_float_token` decodes (#2902), not as either mode's
            // display spelling -- see that function's doc for why the token
            // is unparseable as an ordinary number. Same in both modes; the
            // spelling is re-derived from the `f64` downstream, per mode.
            // `infinite_fmt` and `nan_fmt` are unreachable from here --
            // every NaN/infinite case is already handled by the arms above,
            // before this fallback -- so which are passed only matters for
            // reading. `check_value_tree_depth` above already validated
            // `depth`, so `to_json_at_depth`'s own internal
            // `assert_value_tree_depth` at this same depth cannot fire.
            other => other.to_json_at_depth(
                depth,
                false,
                push_number_jq_compat,
                crate::json::validate::computed_float_token,
                infinite_float_preview_text,
                push_printed_nan,
            ),
        })
    }

    /// [`to_json_for_reindex`](Self::to_json_for_reindex)'s text, indexed as
    /// bridge text ([`JsonIndex::build_reindex`](crate::json::JsonIndex::build_reindex))
    /// so its number tokens decode back to the values they stand for.
    ///
    /// The one way to get a cursor over this bridge: pairing the text with
    /// its index here means no call site can index bridge text as if it were
    /// a user document (which would read every NaN, infinity and computed
    /// float as `null`) -- nor the reverse, which is #3034.
    ///
    /// In jq mode ([`EvalSemantics::REINDEX_BRIDGE_KEEPS_IDENTITY`], #3069)
    /// the document also remembers `self`, so a container read back out of
    /// it is `self`'s own storage rather than a rebuild -- see the
    /// crate-private `bridge_provenance` module.
    pub fn reindexed<S: EvalSemantics>(&self) -> Result<ReindexedDoc, EvalError> {
        #[cfg(test)]
        {
            reindex_count::bump();
            if let Self::String(text) = self {
                reindex_count::bump_string(text.len());
            }
            if !self.is_scalar_root() {
                reindex_count::bump_container();
            }
        }
        let (text, facts) = self.to_json_for_reindex_with_facts::<S, false>()?;
        let mut doc = ReindexedDoc::new(
            text,
            S::REINDEX_BRIDGE_KEEPS_IDENTITY.then_some(self),
            self.is_scalar_root(),
            facts,
        )?;
        // ADR-0030 P2 (#5429): a built value crossing the bridge under the presentation gate keeps
        // its handles for the stage on the other side (`presentation_bridge`).
        if S::TAG == EvalTag::Yq
            && (crate::jq::presentation_src::stamped()
                || crate::jq::presentation_src::has_flow()
                || crate::jq::node_text::active()
                || crate::jq::tostring_style::has_any_marks())
        {
            doc.register_presentation(self);
        }
        Ok(doc)
    }

    /// [`reindexed`](Self::reindexed) within `budget` (#7946): `Ok(None)`, and nothing indexed,
    /// when the text passed one of the budget's limits and its `over` answered `None`.
    pub(crate) fn reindexed_within<S: EvalSemantics>(
        &self,
        budget: &mut ReindexBudget<'_>,
    ) -> Result<Option<ReindexedDoc>, EvalError> {
        #[cfg(test)]
        {
            reindex_count::bump();
            if let Self::String(text) = self {
                reindex_count::bump_string(text.len());
            }
            if !self.is_scalar_root() {
                reindex_count::bump_container();
            }
        }
        let Some((text, facts)) = self.to_json_for_reindex_within::<S>(budget)? else {
            return Ok(None);
        };
        let mut doc = ReindexedDoc::new(
            text,
            S::REINDEX_BRIDGE_KEEPS_IDENTITY.then_some(self),
            self.is_scalar_root(),
            facts,
        )?;
        // #9420/#6547: a right side or an update body is re-indexed here.
        if S::TAG == EvalTag::Yq
            && (crate::jq::presentation_src::stamped()
                || crate::jq::presentation_src::has_flow()
                || crate::jq::node_text::active()
                || crate::jq::tostring_style::has_any_marks())
        {
            doc.register_presentation(self);
        }
        Ok(Some(doc))
    }

    /// How many nodes this value's text writes out, and how many distinct nodes it holds
    /// (#7946): a container met from several parents (`[., .]`'s element, `$x` placed twice) is
    /// written once per parent but held once, so a value that shares its parts has far more of
    /// the first than of the second, and the second is what jq holds. `None` past the value
    /// depth the writer refuses at, where the writer's own refusal answers instead.
    ///
    /// One walk, linear in the distinct nodes. A container another handle shares is counted once
    /// and its count remembered by its storage ([`ArrayOf::storage_key`],
    /// [`ObjectMapOf::storage_key`]); one only this tree holds cannot be met twice and is not
    /// remembered. An array's storage can be shared by windows on it that are different nodes
    /// (`.[0:2]` and `.[0:1]` of one array), so a shared array's elements are walked once for the
    /// whole storage, their written counts kept as running sums, and each window's count is the
    /// sum over its range: an element only that storage holds is not walked again for each window
    /// (#7946's review: the value `[., 1] | [.[0:2], .[0:1]]` builds when repeated `N` times holds
    /// about `4N` nodes, and was walked `2^N` times). Every element of the storage counts as held, those outside the window
    /// included, as jq holds them too; one past the writer's depth refuses here even outside
    /// the window, which leaves the value to the writer. An object's key is not a node here: the
    /// measure is a ratio, and keys only scale both sides alike. The written count saturates.
    ///
    /// `cap` bounds the walk: it gives up, `None`, once it has made more than `cap` visits (a
    /// node walked, or a remembered count read for one met again), so a large value costs at most
    /// `cap` visits however wide or deep it is, or however many times it places one shared part.
    pub(crate) fn written_and_held_nodes(&self, cap: u64) -> Option<(u64, u64)> {
        #[derive(PartialEq, Eq, PartialOrd, Ord)]
        enum Key {
            Array(usize, usize, usize),
            Object(usize, usize),
        }
        struct Walk {
            seen: alloc::collections::BTreeMap<Key, u64>,
            /// A shared array storage's running sums of its elements' written counts, by its
            /// address: entry `i` is the sum over the first `i` elements.
            sums: alloc::collections::BTreeMap<usize, Vec<u64>>,
            held: u64,
            visits: u64,
            cap: u64,
        }
        impl Walk {
            /// One more visit, or `None` past the cap.
            fn visit(&mut self) -> Option<()> {
                self.visits += 1;
                (self.visits <= self.cap).then_some(())
            }
            /// One more distinct node, visited.
            fn hold(&mut self) -> Option<()> {
                self.held += 1;
                self.visit()
            }
        }
        /// A node's written count: a scalar's inline, a container's through [`container`] or
        /// [`window`].
        fn walk(value: &OwnedValue, depth: usize, w: &mut Walk) -> Option<u64> {
            match value {
                OwnedValue::Array(items) if items.is_shared() => window(items, depth, w),
                OwnedValue::Array(items) => container(None, items.iter(), depth, w),
                OwnedValue::Object(map) => {
                    let key = map.is_shared().then(|| {
                        let (a, b) = map.storage_key();
                        Key::Object(a, b)
                    });
                    container(key, map.occurrences().map(|(_, v)| v), depth, w)
                }
                _ => {
                    w.hold()?;
                    Some(1)
                }
            }
        }
        /// A shared array's written count: its storage's elements walked once, at the first
        /// window on it met, and each window's count read from the running sums.
        fn window(items: &ArrayVec, depth: usize, w: &mut Walk) -> Option<u64> {
            let (addr, start, len) = items.storage_key();
            let key = Key::Array(addr, start, len);
            if let Some(written) = w.seen.get(&key) {
                let written = *written;
                w.visit()?;
                return Some(written);
            }
            if !w.sums.contains_key(&addr) {
                check_value_tree_depth(depth).ok()?;
                let all = items.inner.as_slice();
                if !all.is_empty() {
                    check_value_tree_depth(depth + 1).ok()?;
                }
                let mut sums = Vec::with_capacity(all.len() + 1);
                let mut sum = 0u64;
                sums.push(sum);
                for child in all {
                    sum = sum.saturating_add(child_count(child, depth, w)?);
                    sums.push(sum);
                }
                w.sums.insert(addr, sums);
            }
            w.hold()?;
            let sums = &w.sums[&addr];
            let written = 1u64.saturating_add(sums[start + len] - sums[start]);
            w.seen.insert(key, written);
            Some(written)
        }
        /// A child's written count: a scalar's inline, without a call.
        #[inline]
        fn child_count(child: &OwnedValue, depth: usize, w: &mut Walk) -> Option<u64> {
            match child {
                OwnedValue::Array(_) | OwnedValue::Object(_) => walk(child, depth + 1, w),
                _ => {
                    w.hold()?;
                    Some(1)
                }
            }
        }
        /// A container's written count, remembered under `key` when another handle shares it.
        /// Its scalar children are counted in its own loop, without a call each.
        fn container<'v>(
            key: Option<Key>,
            children: impl Iterator<Item = &'v OwnedValue>,
            depth: usize,
            w: &mut Walk,
        ) -> Option<u64> {
            if let Some(written) = key.as_ref().and_then(|key| w.seen.get(key)) {
                let written = *written;
                w.visit()?;
                return Some(written);
            }
            check_value_tree_depth(depth).ok()?;
            w.hold()?;
            let mut written = 1u64;
            let mut children = children.peekable();
            if children.peek().is_some() {
                // The writer checks every node's depth, a scalar's too: past it, it refuses.
                check_value_tree_depth(depth + 1).ok()?;
            }
            for child in children {
                written = written.saturating_add(child_count(child, depth, w)?);
            }
            if let Some(key) = key {
                w.seen.insert(key, written);
            }
            Some(written)
        }
        let mut w = Walk {
            seen: alloc::collections::BTreeMap::new(),
            sums: alloc::collections::BTreeMap::new(),
            held: 0,
            visits: 0,
            cap,
        };
        let written = walk(self, 0, &mut w)?;
        Some((written, w.held))
    }

    /// Whether a NaN-valued number literal is reachable from this value, each shared storage
    /// looked at once (#8419): a handle that another handle shares is remembered by its
    /// storage, so a value whose spelled-out tree doubles at every level (`[., .[0:1]]` folded
    /// N times) costs its distinct nodes, not its 2^N paths. A shared array storage's elements
    /// are judged once, at the first window on it met, and each window is answered from the
    /// running count of reaching elements, as #7946's [`written_and_held_nodes`] counts them.
    ///
    /// A plain walk, stopping at the first literal found and remembering nothing, is tried first
    /// for at most [`NAN_LITERAL_PLAIN_VISITS`] nodes: the bridge asks this of every value it
    /// takes, and remembering a part that another handle holds (`to_entries` shares every value
    /// it places) cost a map entry per call on values met only once (+1.5% instructions on a
    /// 200,000-key `with_entries`). Only a value larger than that is walked again with the memo.
    ///
    /// [`written_and_held_nodes`]: Self::written_and_held_nodes
    pub(crate) fn reaches_nan_literal(&self) -> bool {
        /// The answer, or `None` once `budget` nodes have been visited.
        fn plain(value: &OwnedValue, budget: &mut usize) -> Option<bool> {
            #[cfg(test)]
            NAN_LITERAL_PLAIN_WALK_VISITS.with(|visits| visits.set(visits.get() + 1));
            *budget = budget.checked_sub(1)?;
            match value {
                OwnedValue::NumberLiteral(NumberRepr::Float(f), _) => Some(f.is_nan()),
                OwnedValue::Array(items) => {
                    for child in items {
                        if plain(child, budget)? {
                            return Some(true);
                        }
                    }
                    Some(false)
                }
                OwnedValue::Object(map) => {
                    for child in map.values() {
                        if plain(child, budget)? {
                            return Some(true);
                        }
                    }
                    Some(false)
                }
                OwnedValue::Null
                | OwnedValue::Bool(_)
                | OwnedValue::Int(_)
                | OwnedValue::Float(_)
                | OwnedValue::NumberLiteral(..)
                | OwnedValue::SpelledScalar(..)
                | OwnedValue::String(_) => Some(false),
            }
        }
        if let Some(reaches) = plain(self, &mut { NAN_LITERAL_PLAIN_VISITS }) {
            return reaches;
        }
        struct Seen {
            /// A shared object's verdict, by its storage.
            objects: alloc::collections::BTreeMap<(usize, usize), bool>,
            /// A shared array storage's running counts of reaching elements, by its address:
            /// entry `i` counts the first `i` elements.
            counts: alloc::collections::BTreeMap<usize, Vec<usize>>,
        }
        fn walk(value: &OwnedValue, seen: &mut Seen) -> bool {
            #[cfg(test)]
            NAN_LITERAL_WALK_VISITS.with(|visits| visits.set(visits.get() + 1));
            match value {
                OwnedValue::NumberLiteral(NumberRepr::Float(f), _) => f.is_nan(),
                OwnedValue::Array(items) if items.is_shared() => {
                    let (addr, start, len) = items.storage_key();
                    if !seen.counts.contains_key(&addr) {
                        let all = items.inner.as_slice();
                        let mut counts = Vec::with_capacity(all.len() + 1);
                        let mut count = 0usize;
                        counts.push(count);
                        for child in all {
                            count += usize::from(walk(child, seen));
                            counts.push(count);
                        }
                        seen.counts.insert(addr, counts);
                    }
                    let counts = &seen.counts[&addr];
                    counts[start + len] != counts[start]
                }
                OwnedValue::Array(items) => items.iter().any(|child| walk(child, seen)),
                OwnedValue::Object(map) if map.is_shared() => {
                    let key = map.storage_key();
                    if let Some(&reaches) = seen.objects.get(&key) {
                        return reaches;
                    }
                    let reaches = map.values().any(|child| walk(child, seen));
                    seen.objects.insert(key, reaches);
                    reaches
                }
                OwnedValue::Object(map) => map.values().any(|child| walk(child, seen)),
                OwnedValue::Null
                | OwnedValue::Bool(_)
                | OwnedValue::Int(_)
                | OwnedValue::Float(_)
                | OwnedValue::NumberLiteral(..)
                | OwnedValue::SpelledScalar(..)
                | OwnedValue::String(_) => false,
            }
        }
        walk(
            self,
            &mut Seen {
                objects: alloc::collections::BTreeMap::new(),
                counts: alloc::collections::BTreeMap::new(),
            },
        )
    }

    /// [`reindexed`](Self::reindexed)'s document, spelled as `S` spells it but
    /// keeping no provenance -- for a caller that serializes with one mode's
    /// spelling and evaluates under another (`succinctly yq` re-indexes its
    /// input with jq's spelling and runs yq semantics over it), so that
    /// choosing a spelling does not also register the document with a
    /// provenance table the evaluating mode never reads.
    pub fn reindexed_without_provenance<S: EvalSemantics>(
        &self,
    ) -> Result<ReindexedDoc, EvalError> {
        #[cfg(test)]
        reindex_count::bump();
        let (text, facts) = self.to_json_for_reindex_with_facts::<S, true>()?;
        let mut doc = ReindexedDoc::new(text, None, self.is_scalar_root(), facts)?;
        if matches!(self, Self::String(_)) {
            doc.root_string = Some(self.clone());
        }
        Ok(doc)
    }

    /// [`input_bridge_doc`](Self::input_bridge_doc), or the error
    /// [`reindexed`](Self::reindexed) gives for a value whose text the index cannot hold (#7425),
    /// where `input_bridge_doc` panics.
    pub fn try_input_bridge_doc(&self) -> Result<ReindexedDoc, EvalError> {
        #[cfg(test)]
        reindex_count::bump();
        ReindexedDoc::new(
            self.to_json_input_bridge(),
            None,
            self.is_scalar_root(),
            BridgeFacts::default(),
        )
    }

    /// [`to_json_input_bridge`](Self::to_json_input_bridge)'s text, indexed
    /// as bridge text -- see [`reindexed`](Self::reindexed). Unlike that
    /// one, it keeps no provenance: its serializer spells some scalars for
    /// the input queue rather than for a round trip, so the rule that makes
    /// handing back the source sound (`reindex_bridge_is_identity`) was
    /// never shown to hold for it.
    ///
    /// # Panics
    ///
    /// Panics for a value no index holds (#7425, #7537): [`try_input_bridge_doc`](Self::try_input_bridge_doc)
    /// returns its error instead.
    pub fn input_bridge_doc(&self) -> ReindexedDoc {
        #[cfg(test)]
        reindex_count::bump();
        ReindexedDoc::new(
            self.to_json_input_bridge(),
            None,
            self.is_scalar_root(),
            BridgeFacts::default(),
        )
        .unwrap_or_else(|error| panic!("{}", error.message))
    }

    /// Whether the bridge writes this value as one scalar token (#4154): every
    /// variant but the two containers.
    fn is_scalar_root(&self) -> bool {
        !matches!(self, Self::Array(_) | Self::Object(_))
    }

    /// Whether any mapping in `self` carries an unresolved copied YAML merge key (`<<`, #8766).
    #[doc(hidden)]
    pub fn has_any_copied_merge(&self) -> bool {
        self.has_any_copied_merge_at_depth(0)
    }

    fn has_any_copied_merge_at_depth(&self, depth: usize) -> bool {
        if depth >= MAX_VALUE_TREE_DEPTH {
            return false;
        }
        match self {
            Self::Object(map) => {
                map.has_copied_merge()
                    || map
                        .values()
                        .any(|v| v.has_any_copied_merge_at_depth(depth + 1))
            }
            Self::Array(items) => items
                .iter()
                .any(|item| item.has_any_copied_merge_at_depth(depth + 1)),
            _ => false,
        }
    }

    /// Replace every mapping's copied YAML merge key (`<<`) with the members it names, deepest
    /// first, so YAML output without a `CommentTree` reads back whole (#8502, #8766).
    #[doc(hidden)]
    pub fn splice_copied_merges(&mut self) {
        self.splice_copied_merges_at_depth(0);
    }

    fn splice_copied_merges_at_depth(&mut self, depth: usize) {
        if depth >= MAX_VALUE_TREE_DEPTH {
            return;
        }
        match self {
            Self::Array(items) => {
                if items
                    .iter()
                    .any(|item| item.has_any_copied_merge_at_depth(depth + 1))
                {
                    for item in items.iter_mut() {
                        if item.has_any_copied_merge_at_depth(depth + 1) {
                            item.splice_copied_merges_at_depth(depth + 1);
                        }
                    }
                }
            }
            Self::Object(map) => {
                if map
                    .values()
                    .any(|v| v.has_any_copied_merge_at_depth(depth + 1))
                {
                    for (_, v) in map.iter_mut() {
                        if v.has_any_copied_merge_at_depth(depth + 1) {
                            v.splice_copied_merges_at_depth(depth + 1);
                        }
                    }
                }
                if !map.has_copied_merge() || map.has_shadows() {
                    return;
                }
                splice_copied_merge_object(map);
            }
            _ => {}
        }
    }
}

/// Replace `map`'s copied `"<<"` merge entry with the members of the mapping(s) it names,
/// keeping any key `map` already holds beside `<<` and letting earlier-listed sequence sources
/// win (#8502, #8766).
fn splice_copied_merge_object(map: &mut ObjectMap) {
    let Some(merge) = map.get("<<").cloned() else {
        map.clear_copied_merge();
        return;
    };
    let sources: Vec<&ObjectMap> = match &merge {
        OwnedValue::Object(source) => alloc::vec![source],
        OwnedValue::Array(items) => {
            let sources: Option<Vec<&ObjectMap>> = items
                .iter()
                .rev()
                .map(|item| match item {
                    OwnedValue::Object(source) => Some(source),
                    _ => None,
                })
                .collect();
            let Some(sources) = sources else {
                return;
            };
            sources
        }
        _ => return,
    };
    let mut spliced = ObjectMap::with_capacity(map.len());
    for (key, value) in map.iter() {
        if key != "<<" {
            spliced.insert_shared(SharableString::from(key), value.clone());
            continue;
        }
        for source in &sources {
            for (sk, sv) in *source {
                if sk == "<<" || !map.contains_key(sk) {
                    spliced.insert_shared(SharableString::from(sk), sv.clone());
                }
            }
        }
    }
    *map = spliced;
}

impl ObjectMap {
    /// Look up `name` in this mapping, following copied YAML `<<` merge entries when
    /// [`has_copied_merge`](Self::has_copied_merge) is set (#9015).
    ///
    /// A key the mapping lists itself is returned as is. Only a key it does not list is looked up
    /// in its `<<` mappings (or sequences of mappings in listed order), recursively, the last
    /// source winning. A lookup of `"<<"` itself returns the mapping's own entry without recursing.
    ///
    /// The own key wins even where yq's document order would let a later `<<` override it. The
    /// copy lists a key a merge source wrote at the slot of the own key it replaced and keeps the
    /// source's `<<` entry after it, so `{k: q, <<: {k: 3}}` is the copy of `c: {k: s, <<: *b}`
    /// over `b: {<<: *a, k: q}` (yq: `q`) and has the same shape as the copy of a mapping whose
    /// own key the `<<` should override. A copy records no order, so preferring the `<<` turned
    /// right answers wrong; telling them apart needs the source-node handle of #7243.
    #[inline]
    pub fn get_following_copied_merge(&self, name: &str) -> Option<&OwnedValue> {
        if !self.has_copied_merge() || name == "<<" {
            return self.get(name);
        }
        self.get_following_copied_merge_cold(name, 0)
    }

    #[cold]
    #[inline(never)]
    fn get_following_copied_merge_cold(&self, name: &str, depth: usize) -> Option<&OwnedValue> {
        if depth >= MAX_VALUE_TREE_DEPTH {
            return self.get(name);
        }
        let mut result: Option<&OwnedValue> = None;
        let mut direct: Option<&OwnedValue> = None;
        for (k, v) in self.occurrences() {
            if k == "<<" {
                match v {
                    OwnedValue::Object(src) => {
                        if let Some(hit) = src.get_following_copied_merge_at_depth(name, depth + 1)
                        {
                            result = Some(hit);
                        }
                    }
                    OwnedValue::Array(items) => {
                        for item in items {
                            if let OwnedValue::Object(src) = item {
                                if let Some(hit) =
                                    src.get_following_copied_merge_at_depth(name, depth + 1)
                                {
                                    result = Some(hit);
                                }
                            }
                        }
                    }
                    _ => {}
                }
            } else if k == name {
                direct = Some(v);
            }
        }
        direct.or(result)
    }

    #[inline]
    fn get_following_copied_merge_at_depth(&self, name: &str, depth: usize) -> Option<&OwnedValue> {
        if !self.has_copied_merge() {
            return self.get(name);
        }
        self.get_following_copied_merge_cold(name, depth)
    }
}

/// The refusal of a value or document of `len` bytes that no [`JsonIndex`](crate::json::JsonIndex)
/// can hold, for the reindex bridge and for the CLI's reader of such a document (#7425): one of
/// more than 4 GiB whose interest bits or balanced parentheses pass
/// [`JsonIndex::MAX_COUNT`](crate::json::JsonIndex::MAX_COUNT), two parentheses a value (#7537). A
/// resource limit like the bridge's depth refusal, since jq has no ceiling here.
#[must_use]
pub(crate) fn index_ceiling_message(len: usize) -> String {
    alloc::format!(
        "Cannot index a value of {len} bytes: the index holds at most {} values",
        crate::json::JsonIndex::MAX_COUNT / 2
    )
}

/// How many times an [`OwnedValue`] was serialized and indexed on this thread
/// ([`OwnedValue::reindexed`] and its two siblings), so a test can assert that
/// a route answered without the round trip (#3477). `cfg(test)` only: the shipped build carries no counter.
#[cfg(test)]
pub(crate) mod reindex_count {
    use std::cell::Cell;

    thread_local! {
        static COUNT: Cell<usize> = const { Cell::new(0) };
        static STRING_BYTES: Cell<usize> = const { Cell::new(0) };
        static CONTAINERS: Cell<usize> = const { Cell::new(0) };
    }

    pub(crate) fn bump() {
        COUNT.with(|c| c.set(c.get() + 1));
    }

    pub(crate) fn get() -> usize {
        COUNT.with(Cell::get)
    }

    /// Records the bytes of a string that was written out for a reindex (#6534): a round that
    /// bridges a loop's number costs a few bytes, one that bridges a bound string costs its length.
    pub(crate) fn bump_string(len: usize) {
        STRING_BYTES.with(|c| c.set(c.get() + len));
    }

    pub(crate) fn string_bytes() -> usize {
        STRING_BYTES.with(Cell::get)
    }

    /// Records a [`reindexed`](super::OwnedValue::reindexed) of an array or object (#7935): a
    /// bridged scalar costs a few bytes whatever it is, a bridged container its whole text.
    pub(crate) fn bump_container() {
        CONTAINERS.with(|c| c.set(c.get() + 1));
    }

    pub(crate) fn containers() -> usize {
        CONTAINERS.with(Cell::get)
    }
}

/// Text the reindex bridge wrote, together with the index built over it
/// ([`OwnedValue::reindexed`], [`OwnedValue::input_bridge_doc`]).
///
/// The index is built with
/// [`JsonIndex::build_reindex`](crate::json::JsonIndex::build_reindex), the
/// only construction under which a number read through
/// [`root`](Self::root)'s cursors decodes the bridge's tokens (#3034).
pub struct ReindexedDoc {
    text: String,
    index: crate::json::JsonIndex,
    /// Whether [`bridge_provenance`] holds this document's source, so
    /// dropping the document must unregister it.
    registered: bool,
    /// Whether `presentation_bridge` holds this document's source (ADR-0030 P2, #5429), so
    /// dropping the document must unregister it there too.
    presented: bool,
    /// Whether `index` came from
    /// [`JsonIndex::build_reindex_scalar_from`](crate::json::JsonIndex::build_reindex_scalar_from),
    /// so dropping the document may hand its buffers to [`scalar_index_pool`]
    /// (#4217).
    scalar_root: bool,
    /// The string this document was written from, when its root is one
    /// (#3479). A string survives the round trip unchanged, so a bridge that
    /// needs the root as an `OwnedValue` can take this instead of unescaping
    /// the text it was just escaped into -- which `-R` would otherwise do
    /// once per line.
    root_string: Option<OwnedValue>,
}

/// A byte limit on [`OwnedValue::reindexed_within`]'s text (#7946), and what to do past it.
///
/// Below `limit` the writer pays one compare per container. The first container written past it
/// asks `over` with the text's length so far: `None` stops the write (the caller has a better
/// route for this value), `Some(next)` moves the limit to `next` (`usize::MAX`: never ask again)
/// and the write goes on.
pub(crate) struct ReindexBudget<'a> {
    limit: usize,
    over: Option<&'a mut dyn FnMut(usize) -> Option<usize>>,
}

impl<'a> ReindexBudget<'a> {
    /// No limit: [`OwnedValue::to_json_for_reindex`]'s.
    pub(crate) fn unlimited() -> Self {
        Self {
            limit: usize::MAX,
            over: None,
        }
    }

    /// Ask `over` once the text is longer than `limit` bytes.
    pub(crate) fn new(limit: usize, over: &'a mut dyn FnMut(usize) -> Option<usize>) -> Self {
        Self {
            limit,
            over: Some(over),
        }
    }

    /// The text, `written` bytes so far, has passed the limit: ask where the next one is.
    #[cold]
    #[inline(never)]
    fn passed(&mut self, written: usize) -> Result<(), WriteHalt> {
        let next = match self.over.as_mut() {
            Some(over) => over(written).ok_or(WriteHalt::Budget)?,
            None => usize::MAX,
        };
        self.limit = next;
        Ok(())
    }
}

/// Why [`OwnedValue::write_json_for_reindex`] stopped: the value's own refusal, or its budget's.
enum WriteHalt {
    Error(EvalError),
    Budget,
}

impl WriteHalt {
    /// The error of a write whose budget never stops it.
    fn into_error(self) -> EvalError {
        match self {
            Self::Error(error) => error,
            // patchcov: coverage tolerate-line reason="unreachable: an unlimited budget never stops a write"
            Self::Budget => unreachable!("an unlimited budget never stops a write"),
        }
    }
}

impl From<EvalError> for WriteHalt {
    fn from(error: EvalError) -> Self {
        Self::Error(error)
    }
}

/// What the mappings of a reindexed value hold beyond their JSON text, by byte offset into that
/// text and in its order, so that the index built from the text can answer for them. Both lists
/// stay empty, and unallocated, in jq mode.
#[derive(Default)]
struct BridgeFacts {
    /// The `{` of every mapping with a copied `<<` (#8766).
    copied_merges: Vec<usize>,
    /// The notes of the keys, by their opening quotes (ADR-0034, #6547).
    key_notes: crate::json::light::BridgedKeyNotes,
}

impl ReindexedDoc {
    /// The document of `text`, or the bridge's refusal of a text no index holds (#7425, #7537).
    fn new(
        text: String,
        source: Option<&OwnedValue>,
        scalar_root: bool,
        facts: BridgeFacts,
    ) -> Result<Self, EvalError> {
        // #4154: a one-token document's index follows from its length alone,
        // so it skips the scanner and the directory build the general
        // constructor pays for.
        debug_assert!(
            !scalar_root
                || text
                    .as_bytes()
                    .first()
                    .is_some_and(|b| !matches!(b, b'[' | b'{' | b' ' | b'\n' | b'\t' | b'\r')),
            "a scalar root's bridge text is one token at offset 0, got {text:?}"
        );
        let mut index = if scalar_root {
            crate::json::JsonIndex::build_reindex_scalar_from(text.len(), scalar_index_pool::take())
        } else if crate::json::JsonIndex::can_index(text.len()) {
            // Built in place: every text shorter than 4 GiB is held (#7537).
            crate::json::JsonIndex::build_reindex(text.as_bytes())
        } else {
            crate::json::JsonIndex::try_build_reindex(text.as_bytes())
                .ok_or_else(|| EvalError::resource_limit(index_ceiling_message(text.len())))?
        };
        index.set_copied_merges(facts.copied_merges);
        index.set_key_notes(facts.key_notes);
        // Only a container has storage to share. The key is the text's heap
        // buffer, which -- unlike the index's own address, the
        // `document_token` -- does not move when this struct is returned by
        // value, and cannot be reused while `self` owns it.
        let registered = match source {
            Some(source @ (OwnedValue::Array(_) | OwnedValue::Object(_))) => {
                bridge_provenance::register(text.as_ptr() as usize, source.clone())
            }
            _ => false,
        };
        Ok(Self {
            text,
            index,
            registered,
            presented: false,
            scalar_root,
            root_string: None,
        })
    }

    /// The root cursor over the bridge text.
    pub fn root(&self) -> crate::json::light::JsonCursor<'_> {
        self.index.root(self.text.as_bytes())
    }

    /// The bridge text itself.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The string this document's root was written from, if its root is a
    /// string (#3479); see the field of the same name.
    pub(crate) fn root_string(&self) -> Option<&OwnedValue> {
        self.root_string.as_ref()
    }

    /// Registers `source`, the value this document was written from, with
    /// `presentation_bridge` when it carries a presentation handle (ADR-0030 P2, #5429). Out of
    /// line: only a yq run under the presentation gate that stamped a handle reaches it.
    #[cold]
    #[inline(never)]
    fn register_presentation(&mut self, source: &OwnedValue) {
        if self.presented {
            return;
        }
        let has_tostring_marks = crate::jq::tostring_style::carried_by_any(source);
        let register = match source {
            OwnedValue::Array(_) | OwnedValue::Object(_) => {
                has_tostring_marks
                    || crate::jq::presentation_bridge::carries_handles(source)
                    || crate::jq::node_text::carried_by(source)
            }
            OwnedValue::String(_) if has_tostring_marks => {
                self.root_string = Some(source.clone());
                true
            }
            _ => false,
        };
        if register {
            let mut marked_offsets = Vec::new();
            if has_tostring_marks {
                collect_marked_string_offsets(source, self.root(), &mut marked_offsets);
            }
            crate::jq::presentation_bridge::register(
                self.text.as_ptr() as usize,
                source.clone(),
                marked_offsets,
            );
            self.presented = true;
        }
    }
}

#[cold]
#[inline(never)]
fn collect_marked_string_offsets(
    value: &OwnedValue,
    cursor: crate::json::light::JsonCursor<'_>,
    out: &mut Vec<(usize, OwnedValue)>,
) {
    match value {
        OwnedValue::String(s) if crate::jq::tostring_style::has_any_flag(s) => {
            if let Some(pos) = cursor.text_position() {
                out.push((pos, value.clone()));
            }
        }
        OwnedValue::Array(items) => {
            let mut child = cursor.first_child();
            for item in items {
                let Some(at) = child else {
                    break;
                };
                if crate::jq::tostring_style::carried_by_any(item) {
                    collect_marked_string_offsets(item, at, out);
                }
                child = at.next_sibling();
            }
        }
        OwnedValue::Object(map) => {
            let mut child = cursor.first_child();
            for (_, val) in map.occurrences() {
                let Some(key_cursor) = child else {
                    break;
                };
                let Some(val_cursor) = key_cursor.next_sibling() else {
                    break;
                };
                if crate::jq::tostring_style::carried_by_any(val) {
                    collect_marked_string_offsets(val, val_cursor, out);
                }
                child = val_cursor.next_sibling();
            }
        }
        _ => {}
    }
}

impl Drop for ReindexedDoc {
    fn drop(&mut self) {
        if self.registered {
            bridge_provenance::unregister(self.text.as_ptr() as usize);
        }
        if self.presented {
            crate::jq::presentation_bridge::unregister(self.text.as_ptr() as usize);
        }
        if self.scalar_root {
            scalar_index_pool::give(self.index.take_scalar_parts());
        }
    }
}

/// The buffers of dropped scalar bridge indexes, kept for the next one
/// (#4217).
///
/// A scalar crossing used to allocate its text and three index buffers (the
/// interest bits, their rank and the leaf's parentheses word) and free all
/// four a moment later, once per scalar a query bridges (`del(.)`,
/// `paths(.)`, ... over a million members). The buffers' contents are
/// rewritten for every document, so a retired document hands them on and a
/// crossing in steady state allocates only its text.
///
/// **Not a shared index.** Each live document still owns its own
/// [`JsonIndex`](crate::json::JsonIndex), so
/// [`DocumentCursor::document_token`](super::document::DocumentCursor::document_token),
/// which is derived from the index's address and keys the root witness, the
/// embed table and the slot memo, tells two live scalar documents apart. One
/// prebuilt index shared by every token of the same length would give `5` and
/// `6` the same token.
///
/// Bounded in count and in buffer size, so a burst of documents (or one with
/// a long string root) does not pin memory. `std` only: without a
/// thread-local every document builds fresh, as before.
#[cfg(feature = "std")]
mod scalar_index_pool {
    use crate::json::light::ScalarIndexParts;
    use alloc::vec::Vec;
    use std::cell::RefCell;

    /// Most buffer sets kept per thread.
    pub(super) const KEPT: usize = 8;

    thread_local! {
        static FREE: RefCell<Vec<ScalarIndexParts>> = const { RefCell::new(Vec::new()) };
    }

    pub(super) fn take() -> ScalarIndexParts {
        FREE.try_with(|free| free.borrow_mut().pop())
            .ok()
            .flatten()
            .unwrap_or_default()
    }

    /// Buffer sets currently kept on this thread (tests).
    #[cfg(test)]
    pub(super) fn len() -> usize {
        FREE.with(|free| free.borrow().len())
    }

    pub(super) fn give(parts: ScalarIndexParts) {
        if !parts.is_small() {
            return;
        }
        // `try_with`: a document dropped while the thread's locals are being
        // destroyed just frees its buffers.
        let _ = FREE.try_with(|free| {
            let mut free = free.borrow_mut();
            if free.len() < KEPT {
                free.push(parts);
            }
        });
    }
}

#[cfg(not(feature = "std"))]
mod scalar_index_pool {
    use crate::json::light::ScalarIndexParts;

    pub(super) fn take() -> ScalarIndexParts {
        ScalarIndexParts::default()
    }

    pub(super) fn give(_parts: ScalarIndexParts) {}
}

/// The source value behind each live [`ReindexedDoc`], so that reading a
/// container back out of the bridge returns the storage that went in
/// (#3069).
///
/// jq never copies a value by reading it: `[nan] | [.] == [.]` compares two
/// handles on one array, and `jv_equal`'s identity check answers `true`
/// although the NaN inside is unequal to itself. The bridge serializes a
/// value and re-indexes it as a new document, so every read of a container
/// used to materialize a fresh, value-equal twin -- a second allocation jq
/// never makes, which [`jq_identical`] then correctly refuses.
///
/// **Soundness.** A registered document is exactly `source`'s serialization,
/// and an index is immutable, so the container at any node of it is, value
/// for value, the source subtree that was written there -- whenever the
/// bridge round-trips that subtree unchanged, which
/// [`reindex_bridge_is_identity`](super::eval_generic::reindex_bridge_is_identity)
/// decides per container. Handing back the source's handle therefore changes
/// no value, only whether storage is shared; the table's own strong reference
/// makes any later write through either handle copy first. A container the
/// predicate rejects is simply not in the table and materializes fresh, as
/// before: a miss costs an identity, never a value. The materializer's depth
/// limit is not skipped either: [`to_json_for_reindex`](OwnedValue::to_json_for_reindex)
/// already refused any source deeper than [`MAX_VALUE_TREE_DEPTH`], the same
/// limit `eval::to_owned` walks under, and a subtree is never deeper than
/// the tree it sits in.
///
/// **Where each container is.** A JSON index gives every value *and every
/// object key* one BP node, in document order, so the node the `k`th of them
/// (counting from 0) opens sits at BP position `2k - depth`: `k` opens and
/// `k - depth` closes precede it. The table is therefore computed from
/// `source` alone, by the walk the serializer made (elements in order, each
/// field's key then its value), with no cursor navigation -- a cursor walk
/// over the document measured +15% on a query that reads one element of a
/// 10 MB bridged array. A read still checks the recorded value is the kind
/// of container it stands on before using it, and a debug build checks it
/// against a fresh walk on every hit
/// (`bridge_provenance_positions_match_the_index_3069` pins the arithmetic
/// against the index itself).
///
/// **Cost.** Registering is one `Rc` clone and a push, per bridge crossing
/// of a container, and only in jq mode. The node table itself is built on
/// the first container read out of the document, so a bridged evaluation
/// that only reads scalars never pays for it.
///
/// `#[cfg(feature = "std")]` only, the same `thread_local!` shape and
/// degradation as `eval_generic`'s `embed_table`: without `std` nothing is
/// registered and every read rebuilds, which is the pre-#3069 behaviour.
#[cfg(feature = "std")]
pub(crate) mod bridge_provenance {
    use super::OwnedValue;
    use alloc::vec::Vec;
    use core::cell::OnceCell;
    use std::cell::{Cell, RefCell};

    /// One live bridge document: its text buffer's address, the value it was
    /// serialized from, and -- once some read asks -- every container node
    /// in it, in BP order, with the source storage it stands for (`None`
    /// where the bridge does not round-trip that subtree unchanged).
    struct Registration {
        text: usize,
        source: OwnedValue,
        /// Reads served so far without the table.
        descents: Cell<u32>,
        table: OnceCell<Vec<(usize, Option<OwnedValue>)>>,
    }

    thread_local! {
        static DOCS: RefCell<Vec<Registration>> = const { RefCell::new(Vec::new()) };
        /// `!DOCS.is_empty()`, so the materializer's gate is a plain load.
        static ACTIVE: Cell<bool> = const { Cell::new(false) };
    }

    /// Whether any bridge document is registered at all.
    #[inline]
    pub(crate) fn active() -> bool {
        ACTIVE.with(Cell::get)
    }

    pub(super) fn register(text: usize, source: OwnedValue) -> bool {
        DOCS.with(|d| {
            d.borrow_mut().push(Registration {
                text,
                source,
                descents: Cell::new(0),
                table: OnceCell::new(),
            });
        });
        ACTIVE.with(|a| a.set(true));
        true
    }

    /// Removes the registration for `text` wherever it sits: documents are
    /// usually dropped innermost first, but nothing guarantees it (a lazy
    /// result can hold one past a sibling), so this never truncates.
    pub(super) fn unregister(text: usize) {
        DOCS.with(|d| {
            let mut d = d.borrow_mut();
            if let Some(i) = d.iter().rposition(|r| r.text == text) {
                d.remove(i);
            }
            ACTIVE.with(|a| a.set(!d.is_empty()));
        });
    }

    /// Whether a registered bridge document's text starts at `text` -- the
    /// check a read makes before paying for anything else.
    pub(crate) fn registered(text: usize) -> bool {
        DOCS.with(|d| d.borrow().iter().any(|r| r.text == text))
    }

    /// The source storage for the container at BP position `node` of the
    /// bridge document whose text starts at `text`, or `None` when no
    /// registered document has that text or the container is not one the
    /// bridge round-trips unchanged.
    ///
    /// The first read of a document is served by `descend` (a walk from the
    /// root to `node` alone, skipping every other subtree, which the caller
    /// can do with the document's BP), and the table is built at the second:
    /// a single read out of a large bridged value (`min_by`, `first(.[] |
    /// select(..))`) otherwise pays for every container in it, measured at
    /// +10% on a 7950X for one element of a 10 MB array, while a builtin that
    /// reads every element amortizes the table over all of them.
    pub(crate) fn shared_for(
        text: usize,
        node: usize,
        descend: impl FnOnce(&OwnedValue) -> Option<OwnedValue>,
    ) -> Option<OwnedValue> {
        DOCS.with(|d| {
            let d = d.borrow();
            let reg = d.iter().rev().find(|r| r.text == text)?;
            if reg.table.get().is_none() && reg.descents.get() == 0 {
                reg.descents.set(1);
                return descend(&reg.source);
            }
            let table = reg.table.get_or_init(|| table_of(&reg.source));
            let i = table.binary_search_by_key(&node, |(n, _)| *n).ok()?;
            table[i].1.clone()
        })
    }

    /// Every container in `source`'s serialization, in document order, at
    /// the BP position its node opens at (see the module doc), with its
    /// storage -- or `None` where the bridge does not round-trip it
    /// unchanged, which is where some value inside it does not.
    pub(super) fn table_of(source: &OwnedValue) -> Vec<(usize, Option<OwnedValue>)> {
        /// Records `value` and its subtree; `k` counts the nodes before it.
        /// Returns whether the subtree round-trips unchanged.
        fn walk(
            value: &OwnedValue,
            depth: usize,
            k: &mut usize,
            table: &mut Vec<(usize, Option<OwnedValue>)>,
        ) -> bool {
            let position = 2 * *k - depth;
            *k += 1;
            let round_trips = match value {
                OwnedValue::Array(items) => {
                    let slot = table.len();
                    table.push((position, None));
                    let mut all = true;
                    for item in items {
                        all &= walk(item, depth + 1, k, table);
                    }
                    if all {
                        table[slot].1 = Some(value.clone());
                    }
                    all
                }
                OwnedValue::Object(fields) => {
                    let slot = table.len();
                    table.push((position, None));
                    let mut all = true;
                    for (_, field) in fields.occurrences() {
                        *k += 1; // the key's own node
                        all &= walk(field, depth + 1, k, table);
                    }
                    if all {
                        table[slot].1 = Some(value.clone());
                    }
                    all
                }
                scalar => super::super::eval_generic::reindex_bridge_is_identity(scalar),
            };
            round_trips
        }
        let mut table = Vec::new();
        walk(source, 0, &mut 0, &mut table);
        table
    }
}

/// Whether `shared`, handed back for a node, is the value a fresh walk
/// of that node built (`fresh`) up to the one difference the bridge's
/// round trip is allowed (`reindex_bridge_is_identity`): a bare `Int(n)`
/// reads back as the literal `n`, its only spelling, which renders
/// identically. Everything else must match exactly, NaN payloads and
/// literal spellings included. Debug builds and tests only.
#[cfg(any(test, debug_assertions))]
pub(crate) fn bridge_round_trip_eq(shared: &OwnedValue, fresh: &OwnedValue) -> bool {
    match (shared, fresh) {
        (OwnedValue::Int(n), OwnedValue::NumberLiteral(NumberRepr::Int(m), text)) => {
            n == m && **text == *alloc::format!("{n}")
        }
        (OwnedValue::Array(a), OwnedValue::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| bridge_round_trip_eq(x, y))
        }
        (OwnedValue::Object(a), OwnedValue::Object(b)) => {
            a.occurrence_len() == b.occurrence_len()
                && a.occurrences()
                    .zip(b.occurrences())
                    .all(|((ka, va), (kb, vb))| ka == kb && bridge_round_trip_eq(va, vb))
        }
        _ => alloc::format!("{shared:?}") == alloc::format!("{fresh:?}"),
    }
}

/// Without `std` there is nowhere to register a document, so every read
/// rebuilds -- see the `std` module's doc comment.
#[cfg(not(feature = "std"))]
pub(crate) mod bridge_provenance {
    use super::OwnedValue;

    #[inline]
    pub(crate) fn active() -> bool {
        false
    }

    pub(super) fn register(_text: usize, _source: OwnedValue) -> bool {
        false
    }

    pub(super) fn unregister(_text: usize) {}

    pub(crate) fn registered(_text: usize) -> bool {
        false
    }

    pub(crate) fn shared_for(
        _text: usize,
        _node: usize,
        _descend: impl FnOnce(&OwnedValue) -> Option<OwnedValue>,
    ) -> Option<OwnedValue> {
        None
    }
}

/// The reserved JSON number literal [`OwnedValue::to_json_for_reindex`]
/// writes in place of a computed +Infinity (see [`NEG_INFINITY_SENTINEL`]
/// for -Infinity's spelling) -- #1083/#1087: originally `"1e999"`
/// (naturally overflowing, valid JSON syntax), but that let a reindexed
/// computed Infinity reparse into a `NumberLiteral(Float(inf), "1e999")`
/// bit-for-bit indistinguishable from a genuine document literal that
/// happened to be spelled the same way, misclassifying either direction
/// depending which one a given call site assumed. Redesigned to mirror
/// [`NAN_SENTINEL`]'s two-exponent-marker trick: unparseable as an
/// ordinary number (so it is never mistaken for a *valid* document
/// literal), recognized by [`is_infinity_sentinel`] the same way
/// `is_nan_sentinel` recognizes its sibling, and still built entirely from
/// `[0-9-+.eE]` so `nested_number_span`'s span scan captures it whole.
/// A malformed document span can still spell it; what keeps that from
/// reading as infinity is provenance, not spelling -- only a number read
/// through an index built over bridge text decodes a token
/// (`JsonNumber::bridge_value`, #3034). Distinguished from `NAN_SENTINEL` (`"9e999e999"`) by leading
/// digit rather than a sign prefix, so the sign survives as plain text for
/// [`is_infinity_sentinel`] to read back off, uniformly for both spellings.
pub(crate) const INFINITY_SENTINEL: &str = "8e999e999";

/// The negative-Infinity sibling of [`INFINITY_SENTINEL`].
pub(crate) const NEG_INFINITY_SENTINEL: &str = "-8e999e999";

/// `true`/`false` for [`NEG_INFINITY_SENTINEL`]/[`INFINITY_SENTINEL`],
/// `None` for anything else -- the one definition of the spelling,
/// mirroring [`is_nan_sentinel`] (#1083/#1087), and like it read only
/// through `JsonNumber::bridge_value`'s provenance check (#3034).
pub(crate) fn is_infinity_sentinel(bytes: &[u8]) -> Option<bool> {
    if bytes == NEG_INFINITY_SENTINEL.as_bytes() {
        Some(true)
    } else if bytes == INFINITY_SENTINEL.as_bytes() {
        Some(false)
    } else {
        None
    }
}

/// The correctly-signed sentinel text, used only by
/// [`OwnedValue::to_json_for_reindex`] to smuggle ±Infinity through a
/// JSON-text round-trip -- see [`INFINITY_SENTINEL`]'s own doc comment for
/// why a guaranteed-unparseable (rather than naturally-overflowing)
/// spelling is what makes this safe.
fn overflow_literal(f: f64) -> &'static str {
    overflow_literal_text(f.is_sign_negative())
}

/// [`overflow_literal`] by sign, in the `fn(bool) -> &'static str` shape
/// `to_json_at_depth`'s `infinite_fmt` slot takes (#2877,
/// [`OwnedValue::to_json_input_bridge`]).
fn overflow_literal_text(negative: bool) -> &'static str {
    if negative {
        NEG_INFINITY_SENTINEL
    } else {
        INFINITY_SENTINEL
    }
}

/// The exact text real jq's error-message value previews use for an
/// infinite `f64` reached via computation (the `infinite`/`-infinite`
/// builtins, an arithmetic overflow, or any other value with no source
/// literal text of its own to echo) -- `DBL_MAX`'s shortest round-trip
/// decimal representation, per jq's `jv` (issue #930). Unlike
/// [`overflow_literal`] above, this is for display, not round-tripping, so
/// it uses jq's real number text rather than a smuggling sentinel.
///
/// Hardcoded rather than derived: `DBL_MAX` is a fixed constant, so its
/// shortest round-trip text never changes, and computing it via the
/// `log10`/`pow`-based path the finite branch of
/// [`format_number_jq_compat`] uses would hit the exact `NaN`-mantissa
/// failure that path only avoids by never being called on a non-finite
/// input in the first place.
/// Whether a `NumberLiteral` of double `f` and text `text` is an
/// [`OwnedValue::parsed_infinity`] (#7469): an infinite double under decNumber's word.
#[inline]
pub(crate) fn is_parsed_infinity(f: f64, text: &str) -> bool {
    f.is_infinite() && literal_infinity_sign(text).is_some()
}

pub(crate) fn infinite_float_preview_text(negative: bool) -> &'static str {
    if negative {
        "-1.7976931348623157e+308"
    } else {
        "1.7976931348623157e+308"
    }
}

/// `to_json_yq`'s `infinite_fmt` for yq mode (#1087): keeps the
/// pre-existing `null` substitution. Real yq's own Go `encoding/json`
/// refuses to marshal Infinity at all and errors instead, so replicating
/// jq's `DBL_MAX`-text behavior here would not actually match either
/// oracle. The refusal is the CLI JSON writer's (#6867); this text is the
/// stand-in for the paths that only stringify.
fn yq_infinite_float_json_text(_negative: bool) -> &'static str {
    "null"
}

/// The reserved JSON number literal [`OwnedValue::to_json_for_reindex`]
/// writes in place of NaN (see [`overflow_literal`] for the analogous,
/// naturally-parsing ±Infinity trick, #561). NaN has no decimal literal that
/// IEEE-754 overflow parses to, so this reserves an explicit,
/// guaranteed-unparseable-as-a-real-number token instead (#472): digit-led,
/// so `JsonCursor::value()`'s dispatcher (`src/json/light.rs`, which only
/// recognizes `-`/an ASCII digit as the start of a `Number`) routes it to
/// `StandardJson::Number` rather than `Error`; built entirely from
/// `[0-9-+.eE]`, so `nested_number_span`'s greedy span scan captures it
/// whole; and carrying two exponent markers, so `str::parse::<f64>()`/
/// `::<i64>()` both reject it outright rather than silently overflowing to
/// something else -- see `test_nan_sentinel_is_unparseable_as_a_real_number`.
///
/// Unparseable is not unspellable: a malformed document span can hold the
/// same bytes (#3034). Only a number read through an index built over bridge
/// text decodes it (`JsonNumber::bridge_value`); in a document it is a
/// malformed number like `9e999e998`.
pub(crate) const NAN_SENTINEL: &str = "9e999e999";

/// The bridge token for a document non-finite `literal` (#1071); the caller has already checked
/// it is one of [`NONFINITE_LITERALS`](crate::yaml::NONFINITE_LITERALS).
fn nonfinite_literal_bridge_token(literal: &str) -> String {
    let index = crate::yaml::nonfinite_literal_index(literal).unwrap_or(0);
    crate::json::validate::nonfinite_literal_token(index)
}

/// True if `bytes` is exactly [`NAN_SENTINEL`] -- the one definition of
/// the spelling, so the comparison can't diverge between call sites the way
/// three copies of one predicate did in #106. Spelling only: a reader of a
/// document number goes through `JsonNumber::bridge_value`, which checks
/// that the text is bridge text first (#3034).
pub(crate) fn is_nan_sentinel(bytes: &[u8]) -> bool {
    bytes == NAN_SENTINEL.as_bytes()
}

/// jq (widening, non-strict) value equality -- [`OwnedValue`]'s `PartialEq`
/// impl, and the numeric rule [`owned_value_eq`] falls back to whenever
/// `EvalSemantics::STRICT_NUMERIC_EQUALITY` is unset (jq mode) or an
/// operand isn't numeric. Under yq's stricter rule, equality-consuming
/// builtins route through [`owned_value_eq`] instead of this impl
/// directly (#950) -- see that function's doc comment for the full list
/// and for why a single shared entry point matters here.
///
/// This is deliberately **not** `#[derive]`d. Deriving would compare the
/// representation, so `Int(1)` and `Float(1.0)` -- two spellings of the same
/// JSON number -- would be unequal, and `1 == 1.0` would evaluate to `false`
/// (jq says `true`).
///
/// Semantics, pinned against jq-1.7.1:
///
/// - Numbers compare by value across representations: `1 == 1.0`,
///   `[1] == [1.0]`, `{"a":1} == {"a":1.0}`.
/// - `Int`/`Int` compares exactly as `i64`, so integers beyond 2^53 keep their
///   precision: `9007199254740993 == 9007199254740992` is `false`, as in jq 1.7.
/// - NaN is never equal to itself. This makes the relation partial (hence
///   `PartialEq` and no `Eq`), and matches jq: `nan == nan` is `false`. It is
///   also why this cannot be written as `compare_values(..) == Equal` -- since
///   #421, `compare_values` orders NaN as strictly `Less` than every number,
///   including another NaN, so `<` can match jq; reusing that for `==` would
///   make `nan == nan` true exactly when two NaNs compare `Less`, which is
///   what `<` needs, not what `==` needs.
/// - `-0.0 == 0` and `-0.0 == 0.0`, as in jq.
/// - Objects compare order-insensitively (`IndexMap`'s own `PartialEq`), as in jq.
///
/// Known divergence: above 2^53 a mixed `Int`/`Float` comparison widens the
/// integer to `f64` with a plain cast, whereas jq 1.7 compares two
/// *literals* exactly as decimals and a literal against a computed double
/// through its 17-digit rounding. So `9007199254740993 == 9007199254740992.0`
/// is `true` here and `false` in jq. Every value representable exactly as an
/// `f64` agrees.
///
/// This mode-blind widening is the rule behind `OwnedValue`'s `PartialEq`,
/// which the yq presentation layer also relies on (`align_by_value` in the
/// CLI matches a yq-mode `Int` against the plain-cast double yq's own
/// arithmetic produced, and `owned_value_align_hash` must agree with it).
/// jq-mode `==` does **not** stop here: [`owned_value_eq`] routes a jq-mode
/// numeric pair through [`jq_numeric_cmp`] (#2906), and a yq-mode one
/// through [`numeric_repr_eq_strict`]. jq-mode `==` also answers `true` for
/// one value *instance* ([`jq_identical`]: a parsed NaN, #3309, or one
/// container's storage, #3069) where this `PartialEq` still says a NaN is
/// never equal, so the two differ on a NaN-bearing value compared with
/// itself. Code that needs jq's answer must call [`owned_value_eq`], not
/// `==`, `Vec::contains` or `dedup`.
///
/// `NumberLiteral` compares purely on its parsed [`NumberRepr`], never on the
/// source text -- two spellings of the same number (`1.0` and `1e0`) are
/// equal, matching every other numeric comparison here.
pub(crate) fn numeric_repr_eq(a: NumberRepr, b: NumberRepr) -> bool {
    match (a, b) {
        (NumberRepr::Int(a), NumberRepr::Int(b)) => a == b,
        (NumberRepr::Float(a), NumberRepr::Float(b)) => a == b,
        (NumberRepr::Int(a), NumberRepr::Float(b)) => (a as f64) == b,
        (NumberRepr::Float(a), NumberRepr::Int(b)) => a == (b as f64),
    }
}

/// Like [`numeric_repr_eq`], but for `EvalSemantics::STRICT_NUMERIC_EQUALITY`
/// (yq): an `Int` and a `Float` are never equal regardless of magnitude,
/// even when the same pair would compare equal under [`numeric_repr_eq`]'s
/// widening rule -- real yq treats `2` and `2.0` as genuinely distinct
/// types, unlike jq (#950). This is exactly [`NumberRepr`]'s own derived
/// `PartialEq` (same variant and value, never equal across variants) --
/// spelled out as its own named function so every strict-mode call site
/// reads as "yq's equality rule" rather than an easy-to-miss bare `==`.
pub(crate) fn numeric_repr_eq_strict(a: NumberRepr, b: NumberRepr) -> bool {
    a == b
}

/// jq/yq value equality, generic over `EvalSemantics::STRICT_NUMERIC_EQUALITY`
/// (#950) -- the single definition every equality-consuming builtin should
/// route through (`==`, `!=`, array `-`, `contains`, `inside`, `index`,
/// `indices`, `rindex`, `IN`, `unique`, `unique_by`, `group_by`), so none
/// of them can individually diverge from `==`'s own answer about the same
/// pair of values (a real gap #950's own review round found: several of
/// these builtins still used the plain, always-widening `PartialEq` after
/// the first pass only fixed `==`/`!=` themselves).
///
/// Structural rules (`Null`/`Bool`/`String`/`Array`/`Object`) are
/// identical in both modes -- only how two *numbers* compare differs, so
/// this mirrors [`OwnedValue`]'s own `PartialEq`
/// (`owned_value_eq_at_depth`), just threading `S` into the recursion so
/// strictness applies at every nesting depth, not only the top: `[2.0] ==
/// [2]` and `{"a":2.0} == {"a":2}` are `false` in yq, matching jq's `true`
/// when `S` isn't strict. The one other departure is jq's instance check
/// ([`jq_identical`]), run before the contents are compared: it makes a
/// NaN-bearing value equal to itself, which `PartialEq` never does.
pub(crate) fn owned_value_eq<S: EvalSemantics>(a: &OwnedValue, b: &OwnedValue) -> bool {
    owned_value_eq_at_depth_generic::<S>(a, b, 0)
}

/// jq's subarray search (`jv_array_indexes`), what an *array* key on an
/// *array* means: `[1,2,1,2] | .[[1,2]]` is `[0,2]` (#2429, #3506).
///
/// An index is reported iff `needle` matches `hay` element for element from
/// there, so overlapping matches all count (`[1,1,1] | .[[1,1]]` is `[0,1]`)
/// and a needle running past the end matches nothing. An empty needle and a
/// needle that never matches both answer `[]`, not `null`. Elements compare
/// with [`owned_value_eq`], so the search agrees with `==` on every pair --
/// numeric equality, deep container equality, and a NaN matching nothing.
///
/// O(`hay` x `needle`) worst case, as in jq; each start position stops at its
/// first mismatch.
pub(crate) fn subarray_indices<S: EvalSemantics>(
    hay: &[OwnedValue],
    needle: &[OwnedValue],
) -> OwnedValue {
    OwnedValue::array_from(
        subarray_positions::<S>(hay, needle)
            .map(|start| OwnedValue::Int(start as i64))
            .collect::<Vec<_>>(),
    )
}

/// The start positions [`subarray_indices`] reports, in order and lazily, so
/// `index` can stop at the first and `rindex` can walk from the last (#3453).
///
/// Double-ended on purpose: `rindex([1,2])` over a long array is one backward
/// scan to its first hit, not a forward pass over every window.
pub(crate) fn subarray_positions<'a, S: EvalSemantics>(
    hay: &'a [OwnedValue],
    needle: &'a [OwnedValue],
) -> impl DoubleEndedIterator<Item = usize> + 'a {
    // An empty needle, or one running past the end, has no window to try.
    let windows = if needle.is_empty() || needle.len() > hay.len() {
        0..0
    } else {
        0..hay.len() - needle.len() + 1
    };
    windows.filter(move |&start| window_matches::<S>(&hay[start..start + needle.len()], needle))
}

/// Whether `window` equals `needle` element for element, with `==`'s own
/// element comparison. The one definition of a match for the search's every
/// caller; `window` must be as long as `needle`.
pub(crate) fn window_matches<S: EvalSemantics>(
    window: &[OwnedValue],
    needle: &[OwnedValue],
) -> bool {
    window
        .iter()
        .zip(needle)
        .all(|(x, y)| owned_value_eq::<S>(x, y))
}

pub(crate) fn owned_value_eq_at_depth_generic<S: EvalSemantics>(
    a: &OwnedValue,
    b: &OwnedValue,
    depth: usize,
) -> bool {
    assert_value_tree_depth(depth);
    // ADR-0028: a spelled scalar is equal as what it resolved to. yq's `==`, which reads the
    // text, is `eval::yq_scalar_text_eq`, consulted before this.
    if matches!(a, OwnedValue::SpelledScalar(..)) || matches!(b, OwnedValue::SpelledScalar(..)) {
        return owned_value_eq_at_depth_generic::<S>(&a.canonical(), &b.canonical(), depth);
    }
    match (a, b) {
        // jq's `jv_equal` answers `true` for the same allocation before
        // looking inside it (#3069). Without a NaN inside, identity already
        // implies structural equality, so this only changes an answer where
        // one sits in the container; elsewhere it is a shortcut.
        (OwnedValue::Array(_), OwnedValue::Array(_))
        | (OwnedValue::Object(_), OwnedValue::Object(_))
            if jq_identical::<S>(a, b) =>
        {
            true
        }
        (OwnedValue::Array(a), OwnedValue::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| owned_value_eq_at_depth_generic::<S>(x, y, depth + 1))
        }
        (OwnedValue::Object(a), OwnedValue::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(k, v)| {
                    b.get(k)
                        .is_some_and(|bv| owned_value_eq_at_depth_generic::<S>(v, bv, depth + 1))
                })
        }
        // Every other pairing (Null/Bool/String, Int/Float/NumberLiteral,
        // and any type mismatch) has no further nesting to thread through.
        // A numeric pair takes the mode's own number model -- yq's strict
        // never-widen rule, or jq's decNumber rule (#2906: two literals
        // compare exactly, a literal against a computed double through the
        // 17-digit rounding); a number-vs-non-number comparison (already
        // `false` either way) and everything non-numeric fall straight
        // through to the ordinary `PartialEq`.
        _ => {
            if let (Some(x), Some(y)) = (a.number_repr(), b.number_repr()) {
                if S::STRICT_NUMERIC_EQUALITY {
                    return numeric_repr_eq_strict(x, y);
                }
                if S::DECNUMBER_LITERALS {
                    // A NaN is never `Equal` to the comparator, so the
                    // instance check only runs on pairs it already refused.
                    return jq_numeric_cmp(a, b) == Some(core::cmp::Ordering::Equal)
                        || jq_identical::<S>(a, b);
                }
            }
            a == b
        }
    }
}

/// The exponent and quiet bit of an `f64` NaN: every bit pattern with these
/// set is a quiet NaN whatever the low 51 bits hold.
const QUIET_NAN_BITS: u64 = 0x7ff8_0000_0000_0000;
/// Marks a NaN's payload as a parse identity ([`OwnedValue::nan_instance`]).
/// No computed NaN sets it: the canonical `f64::NAN` has an empty payload,
/// and a computed result that inherited a tagged payload is a bare `Float`,
/// which [`same_nan_instance`] never consults.
const NAN_INSTANCE_TAG: u64 = 1 << 50;
/// Splits the token space in two, so a [`fresh_nan_token`] can never equal an
/// [`address_nan_token`].
const NAN_INSTANCE_FRESH: u64 = 1 << 49;
/// The payload bits a token occupies.
const NAN_INSTANCE_TOKEN_MASK: u64 = NAN_INSTANCE_FRESH - 1;

/// The identity of a NaN token read from a document: its first byte's
/// address. The top byte is dropped first, since AArch64's top-byte-ignore
/// lets tag bits differ between two pointers to one byte (and MTE sets
/// them), and what remains is folded into the token bits so an address
/// wider than them (a 57-bit address space) still keeps its high bits.
/// User-space addresses on today's 48-bit layouts fit the token unchanged.
fn address_nan_token(address: usize) -> u64 {
    let address = address as u64 & ((1 << 56) - 1);
    (address ^ (address >> 49)) & NAN_INSTANCE_TOKEN_MASK
}

/// `to_json`'s NaN text: `null`, what jq prints for every NaN. The `String` form the nested
/// printer the tests keep takes; the printer itself takes [`push_printed_nan`] (#5594).
#[cfg(test)]
fn printed_nan(f: f64) -> String {
    let mut out = String::new();
    push_printed_nan(&mut out, f);
    out
}

/// `to_json`'s NaN text, `null`, appended to `out`: the form the printer takes (#5594).
fn push_printed_nan(out: &mut String, _: f64) {
    out.push_str("null");
}

/// Whether `f` is a NaN carrying a parse identity in its payload.
fn is_nan_instance(f: f64) -> bool {
    f.is_nan() && f.to_bits() & NAN_INSTANCE_TAG != 0
}

/// [`push_nan_instance_token`]'s text as a `String`: the form the nested printer the tests keep
/// takes (#5594).
#[cfg(test)]
fn nan_instance_token(f: f64) -> String {
    let mut out = String::new();
    push_nan_instance_token(&mut out, f);
    out
}

/// The reindex bridge's spelling of a parsed NaN
/// ([`OwnedValue::nan_instance`]), appended to `out`: [`NAN_SENTINEL`], then
/// `e` and the double's bits in decimal, so the instance survives the round
/// trip (#3309). Still digit-led, drawn from `[0-9e]` and carrying several
/// exponent markers, so it is a number span to the scanner and unparseable
/// as a real number, like the sentinel itself. A NaN without a parse
/// identity is written as the plain sentinel. Appended rather than returned
/// since #5594, so the printers allocate nothing for it.
fn push_nan_instance_token(out: &mut String, f: f64) {
    use core::fmt::Write;
    out.push_str(NAN_SENTINEL);
    if is_nan_instance(f) {
        // Writing into a `String` is infallible.
        let _ = write!(out, "e{}", f.to_bits());
    }
}

/// Decodes a [`push_nan_instance_token`] token back to the tagged double it was
/// written from; `None` for anything else, the plain sentinel included.
fn parse_nan_instance_token(bytes: &[u8]) -> Option<f64> {
    let digits = bytes
        .strip_prefix(NAN_SENTINEL.as_bytes())?
        .strip_prefix(b"e")?;
    if !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let bits: u64 = core::str::from_utf8(digits).ok()?.parse().ok()?;
    let f = f64::from_bits(bits);
    is_nan_instance(f).then_some(f)
}

/// A token no earlier call returned (until the counter wraps its 49 bits).
/// `AtomicUsize` rather than `AtomicU64` so targets without 64-bit atomics
/// still build, as `eval.rs`'s `NEXT_INVOCATION` does.
fn fresh_nan_token() -> u64 {
    static NEXT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed) as u64;
    NAN_INSTANCE_FRESH | (n & NAN_INSTANCE_TOKEN_MASK)
}

/// jq compares two *parsed* NaNs by instance, not by value (#3309): they are
/// `==` exactly when both are [`OwnedValue::nan_instance`]s of the same
/// parse. Any computed NaN, bare `Float` or not, is equal to nothing.
///
/// Consulted by jq-mode equality only. Ordering is untouched: jq sorts a
/// NaN below every number, itself included (`.a < .a` is `true` in 1.7.1),
/// and [`cmp_f64`] already does.
pub(crate) fn same_nan_instance(a: &OwnedValue, b: &OwnedValue) -> bool {
    fn tagged_bits(value: &OwnedValue) -> Option<u64> {
        match value {
            OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => {
                let bits = f.to_bits();
                (bits & NAN_INSTANCE_TAG != 0).then_some(bits)
            }
            _ => None,
        }
    }
    matches!((tagged_bits(a), tagged_bits(b)), (Some(x), Some(y)) if x == y)
}

/// Whether `a` and `b` are the same value *instance* in jq's sense, the
/// `jv_identical` check `jv_equal` runs before comparing contents: one
/// parsed NaN ([`same_nan_instance`], #3309), or two handles on one array or
/// object's storage (#3069). Always `false` in yq mode.
///
/// The one definition of that check: [`owned_value_eq_at_depth_generic`]
/// runs it before comparing contents, and a caller that orders with
/// `compare_values` but must answer `==` first (jq's `bsearch`) runs it at
/// its probe, since the order never reports two NaN-holding values `Equal`,
/// identical or not.
pub(crate) fn jq_identical<S: EvalSemantics>(a: &OwnedValue, b: &OwnedValue) -> bool {
    if !S::EQUALITY_SHORT_CIRCUITS_ON_IDENTITY {
        return false;
    }
    match (a, b) {
        (OwnedValue::Array(a), OwnedValue::Array(b)) => a.ptr_eq(b),
        (OwnedValue::Object(a), OwnedValue::Object(b)) => a.ptr_eq(b),
        _ => same_nan_instance(a, b),
    }
}

/// jq 1.7.1's `jv_identical`, exactly: the test the path-mode interpreter
/// (#5223) applies at jq's three register check sites.
///
/// Two values must agree on `kind_flags` first, so a number *literal* is never
/// identical to a computed number. After that, an allocated `jv` (array,
/// object, string, number literal) compares by pointer, and anything else by
/// the bits of its payload:
///
/// - `null`/`true`/`false` compare by kind and value;
/// - `Int`/`Float` are computed doubles and compare by their `f64` bits, so
///   `Int(2)` and `Float(2.0)` are identical and `0.0` and `-0.0` are not;
/// - arrays, objects, strings and number literals compare by storage
///   ([`OwnedValue::shares_storage_with`]).
///
/// Unlike [`jq_identical`], which `==` consults only for containers and NaN
/// instances, this is the whole rule. Its precondition is promotion: an
/// unpromoted string or literal is identical to nothing, so a caller that
/// asks it of document scalars materializes them promoted first
/// (`promote_identities`).
pub(crate) fn jv_identical(a: &OwnedValue, b: &OwnedValue) -> bool {
    match (a, b) {
        (OwnedValue::Null, OwnedValue::Null) => true,
        (OwnedValue::Bool(x), OwnedValue::Bool(y)) => x == y,
        // A computed number is its double: compared by bits.
        (OwnedValue::Int(_) | OwnedValue::Float(_), OwnedValue::Int(_) | OwnedValue::Float(_)) => {
            a.as_f64().map(f64::to_bits) == b.as_f64().map(f64::to_bits)
        }
        _ => a.shares_storage_with(b),
    }
}

/// Order two `f64`s the way jq's own comparator does: NaN sorts strictly
/// below every other float, including another NaN (#421).
///
/// `f64::partial_cmp` returns `None` whenever either operand is NaN, which is
/// why every caller here used to fall back to `Ordering::Equal` -- silently
/// treating NaN as equal to any number instead of ordered against it. Real jq
/// (verified against jq-1.7.1) instead treats NaN as smaller than anything,
/// even itself:
///
/// ```text
/// nan <  1    -> true      nan >  1    -> false
/// nan <= 1    -> true      nan >= 1    -> false
/// 1   <  nan  -> false     1   >  nan  -> true
/// nan <  nan  -> true      nan <= nan  -> true
/// nan >= nan  -> false     nan == nan  -> false  (a separate, hand-written `PartialEq`)
/// ```
///
/// Deliberately **not** a strict weak ordering: `cmp_f64(NaN, NaN)` answers
/// `Less` regardless of which argument is which, so both directions between
/// the same two NaNs report `Less` -- a genuine antisymmetry violation. This
/// matches jq's own comparator exactly (its C `qsort`-based sort has the
/// identical property); see [`super::eval::compare_values`]'s doc comment for
/// how narrow the practical fallout of that is.
pub(crate) fn cmp_f64(a: f64, b: f64) -> core::cmp::Ordering {
    use core::cmp::Ordering;
    if a.is_nan() {
        Ordering::Less
    } else if b.is_nan() {
        Ordering::Greater
    } else {
        a.partial_cmp(&b).expect("neither operand is NaN")
    }
}

/// Order two parsed number representations with the exact same per-pair
/// dispatch [`numeric_repr_eq`] uses for equality -- exact `i64` comparison
/// when both are `Int` (so integers beyond 2^53 keep precision, matching the
/// evaluators' plain `(Int, Int)` ordering arm), exact `f64` comparison when
/// both are `Float`, and `f64`-widening for a mixed pair (the same
/// precision-losing widen the mixed `Int`/`Float` ordering arms use).
///
/// This exists so a `NumberLiteral` operand orders consistently with how it
/// compares equal: before this, `compare_values` tried exact `i64` first for
/// *any* `NumberLiteral` pair while `==` always widened mixed pairs to `f64`,
/// so `9007199254740993 == 9007199254740992.0` could be `true` while
/// `9007199254740993 > 9007199254740992.0` was also `true` -- sort and
/// `unique`/`group_by` disagreeing with `==` about the same two numbers.
///
/// The NaN rule (#421) is centralized in [`cmp_f64`], not repeated here.
///
/// Like [`numeric_repr_eq`], this is the mode-blind plain widening: yq-mode
/// ordering uses it as is, while jq-mode ordering (`compare_values`) uses
/// [`jq_numeric_cmp`] for any pair that is not `Int`/`Int` or
/// `Float`/`Float` (#2906).
pub(crate) fn numeric_repr_cmp(a: NumberRepr, b: NumberRepr) -> core::cmp::Ordering {
    match (a, b) {
        (NumberRepr::Int(a), NumberRepr::Int(b)) => a.cmp(&b),
        (NumberRepr::Float(a), NumberRepr::Float(b)) => cmp_f64(a, b),
        (NumberRepr::Int(a), NumberRepr::Float(b)) => cmp_f64(a as f64, b),
        (NumberRepr::Float(a), NumberRepr::Int(b)) => cmp_f64(a, b as f64),
    }
}

/// Compare two number literals exactly, by their decimal digits, the way
/// jq's `jvp_number_cmp` compares two decNumber literals
/// (`decNumberCompare`, #2906): neither side is converted to `f64`, so
/// `869389897822472004` vs `869389897822472004.0` is `Equal` and
/// `869389897822472004` vs `869389897822471936.5` is `Greater`, whatever
/// doubles those spellings round to. Accepts every spelling the literal
/// paths store (RFC 8259 numbers plus #1171's `.5`/`-.5` leniency); `-0`
/// and `0` are equal.
pub(crate) fn cmp_decimal_literals(a: &str, b: &str) -> core::cmp::Ordering {
    use core::cmp::Ordering;
    // #7924: each side as jq's decNumber holds it, rounded at parse time, not as written.
    let (a_negative, a_digits, a_exponent) = jq_context_decimal(a);
    let (b_negative, b_digits, b_exponent) = jq_context_decimal(b);
    let sign = |negative: bool, digits: &[u8]| -> i8 {
        if digits.is_empty() {
            0
        } else if negative {
            -1
        } else {
            1
        }
    };
    let (a_sign, b_sign) = (sign(a_negative, &a_digits), sign(b_negative, &b_digits));
    if a_sign != b_sign {
        return a_sign.cmp(&b_sign);
    }
    if a_sign == 0 {
        return Ordering::Equal;
    }
    // An overflowed literal is decNumber's infinity: equal to another of its sign, past every
    // finite one.
    let (a_infinite, b_infinite) = (
        a_exponent == INFINITE_EXPONENT,
        b_exponent == INFINITE_EXPONENT,
    );
    if a_infinite || b_infinite {
        let magnitude = a_infinite.cmp(&b_infinite);
        return if a_negative {
            magnitude.reverse()
        } else {
            magnitude
        };
    }
    // Same nonzero sign: the magnitude with its leading digit further left
    // is larger; at the same position, the digit strings (no leading or
    // trailing zeros) order lexicographically, a proper prefix being smaller.
    let a_lead = a_digits.len() as i128 + a_exponent;
    let b_lead = b_digits.len() as i128 + b_exponent;
    let magnitude = a_lead.cmp(&b_lead).then_with(|| a_digits.cmp(&b_digits));
    if a_negative {
        magnitude.reverse()
    } else {
        magnitude
    }
}

/// The exponent [`jq_context_decimal`] gives a literal that overflows to decNumber's infinity.
const INFINITE_EXPONENT: i128 = i128::MAX;

/// A literal as jq 1.7.1 and 1.8.2 hold it once `decNumberFromString` has parsed it in jq's
/// context (#7924): [`decompose_decimal_literal`]'s `(negative, digits, exponent)`, rounded.
///
/// That context (`DEC_INIT_BASE`, `digits` raised to 147,483,648, `jv.c`'s `tsd_dec_ctx_get`) has
/// `Emax` 999,999,999 and `Etiny` -1,147,483,646 ([`LITERAL_EMAX`], [`LITERAL_ETINY`]) and rounds
/// half-up. A digit whose exponent is below `Etiny` is dropped, rounding on the first one dropped,
/// so `1e-1999999999` is zero and `12e-1147483647` is `1e-1147483646`: the value the printer
/// already shows ([`round_to_literal_etiny`]), and the one `decNumberCompare` compares. A value
/// whose leading digit's exponent is past `Emax` is an infinity of its sign, reported as
/// [`INFINITE_EXPONENT`]. The coefficient limit of 147,483,648 digits is not modelled.
fn jq_context_decimal(text: &str) -> (bool, Vec<u8>, i128) {
    let (negative, mut digits, mut exponent) = decompose_decimal_literal(text);
    if digits.is_empty() {
        return (negative, digits, exponent);
    }
    if exponent < LITERAL_ETINY {
        let drop = LITERAL_ETINY - exponent;
        if drop > digits.len() as i128 {
            digits.clear();
        } else {
            let keep = digits.len() - drop as usize;
            let round_up = digits[keep] >= b'5';
            digits.truncate(keep);
            exponent = LITERAL_ETINY;
            if round_up {
                // Add one at the last kept place; a carry out of the top lengthens the coefficient.
                match digits.iter().rposition(|d| *d != b'9') {
                    Some(i) => {
                        digits[i] += 1;
                        digits.truncate(i + 1);
                        exponent += (keep - i - 1) as i128;
                    }
                    None => {
                        exponent += digits.len() as i128;
                        digits.clear();
                        digits.push(b'1');
                    }
                }
            }
            while digits.last() == Some(&b'0') {
                digits.pop();
                exponent += 1;
            }
        }
    }
    if !digits.is_empty() && exponent + digits.len() as i128 - 1 > LITERAL_EMAX {
        exponent = INFINITE_EXPONENT;
    }
    (negative, digits, exponent)
}

/// Whether a number literal is zero as jq's decNumber holds it (#7924): written as zero
/// ([`literal_is_zero`]), or rounded to zero at parse time past `Etiny` (`1e-1999999999`). A
/// spelling with no digit (a document's `Infinity`, #7469) decomposes to no digits too, and is not
/// zero.
pub(crate) fn literal_rounds_to_zero(magnitude: &str) -> bool {
    literal_is_zero(magnitude)
        || (magnitude.bytes().any(|b| b.is_ascii_digit())
            && jq_context_decimal(magnitude).1.is_empty())
}

/// `(negative, significant digits, exponent)` with value
/// `digits * 10^exponent`, the digits stripped of leading and trailing
/// zeros (empty means zero). Parsing stops at the first byte that is not
/// part of a number, so a stray suffix cannot panic.
fn decompose_decimal_literal(text: &str) -> (bool, Vec<u8>, i128) {
    // Sign-stripping and exponent-digit parsing/saturation each already have
    // exactly one implementation elsewhere in this module
    // ([`strip_leading_sign`], [`parse_literal_exponent`]/[`ExpParse`]) --
    // reuse both instead of adding a third copy of either (#2906 code
    // review; see [`strip_leading_sign`]'s own doc comment for why that
    // pattern keeps getting reintroduced).
    let (negative, rest) = strip_leading_sign(text);
    let bytes = rest.as_bytes();
    let mut i = 0;
    let mut digits = Vec::new();
    let mut exponent: i128 = 0;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        digits.push(bytes[i]);
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            digits.push(bytes[i]);
            exponent -= 1;
            i += 1;
        }
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let exp_start = i + 1;
        let mut j = exp_start;
        if matches!(bytes.get(j), Some(b'-' | b'+')) {
            j += 1;
        }
        let digits_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        // No digits at all (`1e`, `1e+`) contributes nothing, matching the
        // rest of this function's "stop at the first byte that isn't part
        // of a number" leniency -- `parse_literal_exponent` only runs once
        // there's an actual digit string for it to parse and saturate.
        if j > digits_start {
            // `parse_literal_exponent` saturates an over-long exponent to
            // `i128::MIN`/`MAX`; clamp far beyond any exponent a double can
            // distinguish so the digit-count and fraction adjustments around
            // it cannot overflow (a debug-build panic on
            // `1e<45 digits> == 2e<45 digits>`, which reaches this comparison
            // because both doubles are infinite).
            const EXPONENT_CLAMP: i128 = 1 << 100;
            exponent += parse_literal_exponent(&rest[exp_start..j])
                .value()
                .clamp(-EXPONENT_CLAMP, EXPONENT_CLAMP);
        }
    }
    let leading_zeros = digits.iter().take_while(|d| **d == b'0').count();
    digits.drain(..leading_zeros);
    while digits.last() == Some(&b'0') {
        digits.pop();
        exponent += 1;
    }
    (negative, digits, exponent)
}

/// Whether the reindex bridge writes this bare `Int` as a computed-integer token
/// (`crate::json::validate::write_computed_int_token`, #6275) so that it reads back bare.
///
/// In jq's number model a bare `Int` is a computed double, which a `NumberLiteral` of the same
/// digits is not (the two compare differently against a decimal literal), so the bridge must not
/// hand it back as one. Within `2^53` an `Int` is its own double; past it (`range`'s exact walk)
/// the digits are kept. yq's number model has no such distinction. The one definition both
/// bridge writers and the round-trip tests consult.
#[inline]
pub(crate) fn bridge_keeps_int_computed<S: EvalSemantics>(n: i64) -> bool {
    S::TAG == EvalTag::Jq && jq_int_within_exact_f64_range(n)
}

/// How jq orders two number *literals* (`decNumberCompare`), given each one's double (jq's
/// 17-digit-rounded one, [`jq_literal_int_to_f64`] for an integer) and its `i64` when it has one:
/// two integers by value, otherwise by double, and a double tie by the exact decimals, which
/// `texts` compares (it is asked only then, so a caller that holds no spelling reads one only on a
/// tie). The one definition [`jq_numeric_cmp`] and the `min`/`max` walk over document numbers
/// share (#7278).
pub(crate) fn cmp_jq_number_literals(
    a: (f64, Option<i64>),
    b: (f64, Option<i64>),
    texts: impl FnOnce() -> core::cmp::Ordering,
) -> core::cmp::Ordering {
    if let (Some(x), Some(y)) = (a.1, b.1) {
        return x.cmp(&y);
    }
    match cmp_f64(a.0, b.0) {
        core::cmp::Ordering::Equal => texts(),
        strict => strict,
    }
}

/// The tie-break of [`cmp_jq_number_literals`]: two literal spellings compared as exact decimals,
/// byte-equal ones short-circuiting.
pub(crate) fn cmp_literal_texts(a: &str, b: &str) -> core::cmp::Ordering {
    if a == b {
        return core::cmp::Ordering::Equal;
    }
    // #7469: decNumber's infinity (a document's `Infinity`, `-infinity`, `+Infinity`) is a literal
    // that orders past every finite one, `1e1000` included. Only a double tie reaches here, and a
    // finite literal spells no letter, so the check is one byte for every other pair.
    match (literal_infinity_sign(a), literal_infinity_sign(b)) {
        (None, None) => cmp_decimal_literals(a, b),
        // #7924: a finite spelling past `Emax` is that same infinity (`Infinity == 1e1000000000`).
        (a_sign, b_sign) => {
            let overflowed = |text: &str| {
                let (negative, _, exponent) = jq_context_decimal(text);
                match exponent {
                    INFINITE_EXPONENT if negative => -1,
                    INFINITE_EXPONENT => 1,
                    _ => 0,
                }
            };
            let a_sign = a_sign.unwrap_or_else(|| overflowed(a));
            let b_sign = b_sign.unwrap_or_else(|| overflowed(b));
            a_sign.cmp(&b_sign)
        }
    }
}

/// `1` or `-1` for a literal text that spells decNumber's infinity (`Infinity`, `-inf`, ...), `None`
/// for any other: what [`cmp_literal_texts`] orders past every finite literal.
fn literal_infinity_sign(text: &str) -> Option<i8> {
    let body = text.strip_prefix(['-', '+']).unwrap_or(text);
    if !body.starts_with(['i', 'I']) {
        return None;
    }
    let f = crate::json::validate::jq_special_number(text.as_bytes())?;
    f.is_infinite()
        .then_some(if f.is_sign_negative() { -1 } else { 1 })
}

/// jq's own number comparison (`jvp_number_cmp`, `src/jv.c`), behind
/// jq-mode `==` and ordering (#2906): two *literals* compare exactly as
/// decimals (`decNumberCompare`), while any pair involving a *computed*
/// double compares as doubles, a literal converted through the same
/// 17-digit rounding arithmetic uses ([`jq_literal_int_to_f64`]). `None`
/// unless both operands are numbers.
///
/// A `NumberLiteral` (either repr) is a literal; a bare `Int` or `Float` is
/// computed (#6275: arithmetic, `length` and the rounding builtins return a
/// bare `Int`, and jq holds those as doubles). Two literals are ordered by
/// their doubles first and only a double tie falls through to the digit
/// comparison, so sorting document
/// floats pays for text only when two values' doubles coincide (byte-equal
/// spellings short-circuit). That shortcut is sound only because **both
/// doubles come from the same monotone rounding** -- jq's 17-digit one
/// (#2906/#2936): a `Float` literal's stored double is already that
/// ([`parse_i64_or_f64_in`]), and an `Int` literal's is widened here
/// through [`jq_literal_int_to_f64`], never a plain `as f64`. Mixing the
/// two orders wrongly: `869389897822472001` plain-rounds to `…472064`
/// while `869389897822472004.9` 17-digit-rounds to `…471936`, so the
/// doubles would say `>` where the exact decimals say `<`; with both on
/// the 17-digit rounding they tie at `…471936` and the digit comparison
/// decides correctly.
pub(crate) fn jq_numeric_cmp(left: &OwnedValue, right: &OwnedValue) -> Option<core::cmp::Ordering> {
    use core::cmp::Ordering;

    // Two int-bearing operands (bare `Int`, or a `NumberLiteral` carrying an
    // int repr -- the shape every parsed-JSON integer takes) compare by
    // `i64` whenever that agrees with the rule below, without building a
    // `Literal`/`Side` for each operand (and a wasted `as f64` cast per
    // side) first. This is the hot case: document numbers are always
    // `NumberLiteral`, so ordinary `sort`/`unique`/`group_by`/`min`/`max`/
    // `bsearch` over a plain JSON integer array hits it on every comparison
    // (#2906 code review). It agrees when both are literals (exact), when
    // both are bare (two computed values: `compare_values` orders a bare
    // pair by `i64` too, so `==` and ordering cannot disagree about one),
    // and when both magnitudes are within `2^53`, where every `i64` is its
    // own double and the doubles order as the integers do. A literal and a
    // bare `Int` past `2^53` is a literal's 17-digit double against a
    // computed one, which only the general path below orders.
    if let (
        OwnedValue::NumberLiteral(NumberRepr::Int(a), _),
        OwnedValue::NumberLiteral(NumberRepr::Int(b), _),
    ) = (left, right)
    {
        return Some(a.cmp(b));
    }
    fn int_operand(value: &OwnedValue) -> Option<(i64, bool)> {
        match value {
            OwnedValue::Int(n) => Some((*n, false)),
            OwnedValue::NumberLiteral(NumberRepr::Int(n), _) => Some((*n, true)),
            _ => None,
        }
    }
    if let (Some((a, a_literal)), Some((b, b_literal))) = (int_operand(left), int_operand(right)) {
        if a_literal == b_literal
            || (jq_int_within_exact_f64_range(a) && jq_int_within_exact_f64_range(b))
        {
            return Some(a.cmp(&b));
        }
    }

    struct Literal<'a> {
        double: f64,
        int: Option<i64>,
        text: &'a str,
    }
    enum Side<'a> {
        Literal(Literal<'a>),
        Computed(f64),
    }
    fn side(value: &OwnedValue) -> Option<Side<'_>> {
        Some(match value {
            // A bare `Int` is computed: a program literal (`2`) and a
            // document number are `NumberLiteral`s (#1035), so the bare one
            // is what arithmetic, `length`, `floor` and the like return,
            // and jq holds those as doubles (#6275). It widens the way
            // arithmetic widens an `Int` (`int_to_f64`), so `$i + 0.0 == $i`
            // cannot flip for the `range` values past `1e17`, the one
            // exact-`i64` producer there.
            OwnedValue::Int(n) => Side::Computed(jq_literal_int_to_f64(*n)),
            OwnedValue::NumberLiteral(NumberRepr::Int(n), text) => Side::Literal(Literal {
                double: jq_literal_int_to_f64(*n),
                int: Some(*n),
                text,
            }),
            OwnedValue::NumberLiteral(NumberRepr::Float(f), text) => Side::Literal(Literal {
                double: *f,
                int: None,
                text,
            }),
            OwnedValue::Float(f) => Side::Computed(*f),
            _ => return None,
        })
    }
    fn to_double(literal: &Literal<'_>) -> f64 {
        literal.double
    }
    fn cmp_literals(a: &Literal<'_>, b: &Literal<'_>) -> Ordering {
        cmp_jq_number_literals((a.double, a.int), (b.double, b.int), || {
            cmp_literal_texts(a.text, b.text)
        })
    }

    Some(match (side(left)?, side(right)?) {
        (Side::Literal(a), Side::Literal(b)) => cmp_literals(&a, &b),
        (Side::Literal(a), Side::Computed(b)) => cmp_f64(to_double(&a), b),
        (Side::Computed(a), Side::Literal(b)) => cmp_f64(a, to_double(&b)),
        (Side::Computed(a), Side::Computed(b)) => cmp_f64(a, b),
    })
}

impl OwnedValue {
    /// Structural identity: would these two render *identically*?
    ///
    /// Deliberately stricter than [`PartialEq`], which is **jq value
    /// equality** — `Int(1) == Float(1.0)`, `-0.0 == 0.0`, and `NaN` equal to
    /// nothing at all, itself included. That is the right rule for jq's `==`
    /// and the wrong one for asking "has this node changed?", which is what
    /// #763's anchor-soundness gate and #711's alias propagation both need.
    ///
    /// The NaN case is the one that shows why (#1360). An anchored `.nan`
    /// reports a divergence that never happened, so the alias is never
    /// propagated to and its `*x` mark is then dropped as unresolvable:
    ///
    /// ```text
    /// $ printf 'a: &x .nan\nb: *x\n' | yq            '.c = 1'   # b: *x
    /// $ printf 'a: &x .nan\nb: *x\n' | succinctly yq '.c = 1'   # b: .nan
    /// ```
    ///
    /// `.inf` is the control: it compares equal to itself and was already
    /// correct, which is what pins the cause to NaN rather than to floats in
    /// general.
    ///
    /// Floats compare by [`f64::to_bits`], not `total_cmp`: the same answers
    /// on every case here, but it states the intent ("would render
    /// identically") and sidesteps a `-0.0`/NaN-sign discussion. A number
    /// keeps its own spelling, so `Int(1)` is not identical to `Float(1.0)`
    /// nor to a `NumberLiteral` of either — a write that changes only the
    /// spelling is a real change, and treating it as one is what stops it
    /// being silently discarded.
    ///
    /// Objects compare by key **order** as well as content: `emit_yaml_value`
    /// writes fields in order, so two orderings do not render identically
    /// even though jq considers them equal.
    ///
    /// Panics past [`MAX_VALUE_TREE_DEPTH`] levels of nesting (#1005), like
    /// the `PartialEq` beside it.
    #[must_use]
    pub fn identical(&self, other: &Self) -> bool {
        owned_value_identical_at_depth(self, other, 0)
    }
}

/// The recursion behind [`OwnedValue::identical`], carrying the depth guard
/// its trait-shaped sibling cannot.
fn owned_value_identical_at_depth(a: &OwnedValue, b: &OwnedValue, depth: usize) -> bool {
    assert_value_tree_depth(depth);
    /// Two number representations that would render identically.
    fn repr_identical(a: NumberRepr, b: NumberRepr) -> bool {
        match (a, b) {
            (NumberRepr::Int(a), NumberRepr::Int(b)) => a == b,
            (NumberRepr::Float(a), NumberRepr::Float(b)) => a.to_bits() == b.to_bits(),
            // A number that reached `Int` and one that reached `Float` do not
            // render the same way, whatever their values.
            _ => false,
        }
    }
    match (a, b) {
        (OwnedValue::Null, OwnedValue::Null) => true,
        // A spelled scalar renders as its text (ADR-0028), so an alias of one is still an alias.
        (OwnedValue::SpelledScalar(ka, a), OwnedValue::SpelledScalar(kb, b)) => {
            ka == kb && **a == **b
        }
        (OwnedValue::Bool(a), OwnedValue::Bool(b)) => a == b,
        (OwnedValue::Int(a), OwnedValue::Int(b)) => a == b,
        (OwnedValue::Float(a), OwnedValue::Float(b)) => a.to_bits() == b.to_bits(),
        (OwnedValue::NumberLiteral(ra, ta), OwnedValue::NumberLiteral(rb, tb)) => {
            repr_identical(*ra, *rb) && ta == tb
        }
        (OwnedValue::String(a), OwnedValue::String(b)) => a == b,
        (OwnedValue::Array(a), OwnedValue::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| owned_value_identical_at_depth(x, y, depth + 1))
        }
        // Every entry, a repeated key's earlier ones included: this asks whether two values would
        // *render* the same, and `{a: 1, a: 2}` and `{a: 2}` do not (ADR-0027).
        (OwnedValue::Object(a), OwnedValue::Object(b)) => {
            a.occurrence_len() == b.occurrence_len()
                && a.occurrences()
                    .zip(b.occurrences())
                    .all(|((ka, va), (kb, vb))| {
                        ka == kb && owned_value_identical_at_depth(va, vb, depth + 1)
                    })
        }
        // Every cross-variant pair, the number ones included: `Int(1)` and
        // `Float(1.0)` are jq-equal and do not render the same.
        _ => false,
    }
}

impl PartialEq for OwnedValue {
    fn eq(&self, other: &Self) -> bool {
        owned_value_eq_at_depth(self, other, 0)
    }
}

/// Panics past [`MAX_VALUE_TREE_DEPTH`] levels of nesting (#1005) — see
/// that constant's own doc comment for why.
///
/// Can't thread a depth counter through [`PartialEq::eq`] itself (the trait
/// method's signature is fixed), so `Array`/`Object` recurse into this
/// helper directly rather than delegating to `Vec`'s/`IndexMap`'s own `==`
/// (which would call back into [`PartialEq::eq`] and silently reset the
/// depth count to 0 every level, defeating the guard). `Array` mirrors
/// `Vec`'s own positional `==`; `Object` mirrors `IndexMap`'s own
/// order-independent `==` (same length, and every key in `a` maps to an
/// equal value in `b`) — changing either's semantics here would make `==`
/// disagree with itself depending on nesting depth.
fn owned_value_eq_at_depth(a: &OwnedValue, b: &OwnedValue, depth: usize) -> bool {
    assert_value_tree_depth(depth);
    if matches!(a, OwnedValue::SpelledScalar(..)) || matches!(b, OwnedValue::SpelledScalar(..)) {
        return owned_value_eq_at_depth(&a.canonical(), &b.canonical(), depth);
    }
    match (a, b) {
        (OwnedValue::Null, OwnedValue::Null) => true,
        (OwnedValue::Bool(a), OwnedValue::Bool(b)) => a == b,
        (OwnedValue::Int(a), OwnedValue::Int(b)) => a == b,
        (OwnedValue::Float(a), OwnedValue::Float(b)) => a == b,
        (OwnedValue::Int(a), OwnedValue::Float(b)) => {
            numeric_repr_eq(NumberRepr::Int(*a), NumberRepr::Float(*b))
        }
        (OwnedValue::Float(a), OwnedValue::Int(b)) => {
            numeric_repr_eq(NumberRepr::Float(*a), NumberRepr::Int(*b))
        }
        (OwnedValue::NumberLiteral(a, _), OwnedValue::NumberLiteral(b, _)) => {
            numeric_repr_eq(*a, *b)
        }
        (OwnedValue::NumberLiteral(a, _), OwnedValue::Int(b))
        | (OwnedValue::Int(b), OwnedValue::NumberLiteral(a, _)) => {
            numeric_repr_eq(*a, NumberRepr::Int(*b))
        }
        (OwnedValue::NumberLiteral(a, _), OwnedValue::Float(b))
        | (OwnedValue::Float(b), OwnedValue::NumberLiteral(a, _)) => {
            numeric_repr_eq(*a, NumberRepr::Float(*b))
        }
        (OwnedValue::String(a), OwnedValue::String(b)) => a == b,
        (OwnedValue::Array(a), OwnedValue::Array(b)) => {
            a.len() == b.len()
                && a.iter()
                    .zip(b.iter())
                    .all(|(x, y)| owned_value_eq_at_depth(x, y, depth + 1))
        }
        (OwnedValue::Object(a), OwnedValue::Object(b)) => {
            a.len() == b.len()
                && a.iter().all(|(k, v)| {
                    b.get(k)
                        .is_some_and(|bv| owned_value_eq_at_depth(v, bv, depth + 1))
                })
        }
        _ => false,
    }
}

/// The single `Literal -> OwnedValue` conversion every call site should go
/// through (#1062, same pattern as `from_number_literal_boxed`'s own #966
/// fix): `eval.rs`'s `literal_to_owned` delegates here rather than
/// re-matching the same six variants itself. `lazy.rs`'s `JqValue::from_literal`
/// also delegates here for every variant except `NumberLiteral` -- `JqValue`
/// defers that one's parsing until read, a genuine target-type difference
/// this impl doesn't share, so it can't fully delegate.
impl From<&Literal> for OwnedValue {
    #[inline]
    fn from(lit: &Literal) -> Self {
        match lit {
            Literal::Null => Self::Null,
            Literal::Bool(b) => Self::Bool(*b),
            Literal::NumberLiteral(repr, text) => {
                debug_assert!(
                    Some(*repr) == parse_i64_or_f64_in::<JqSemantics>(text)
                        || Some(*repr) == parse_i64_or_f64_in::<YqSemantics>(text)
                        || matches!(repr, NumberRepr::Float(f) if is_nan_instance(*f) && text == "null")
                        || matches!(repr, NumberRepr::Int(n)
                            if crate::yaml::spelled_int_value(text) == Some(*n))
                        || matches!(repr, NumberRepr::Float(f)
                            if crate::yaml::nonfinite_literal_value(text)
                                .is_some_and(|v| v.is_nan() == f.is_nan() && (v.is_nan() || v == *f))),
                    "Literal::NumberLiteral's repr {repr:?} doesn't match a fresh parse of its own text {text:?} under either mode"
                );
                Self::NumberLiteral(*repr, SharableLiteral::from(text.as_str()))
            }
            Literal::Int(n) => Self::Int(*n),
            Literal::Float(f) => Self::Float(*f),
            Literal::String(s) => Self::String(s.clone()),
        }
    }
}

impl From<Literal> for OwnedValue {
    fn from(lit: Literal) -> Self {
        match lit {
            Literal::Null => Self::Null,
            Literal::Bool(b) => Self::Bool(b),
            // #1062: `repr` was already parsed by `parse`'s tokenizer (the
            // same `parse_i64_or_f64` `from_number_literal_boxed` would run
            // again here) -- constructed directly instead of re-parsing
            // `text` and re-deriving the identical value on every visit of
            // this AST node.
            //
            // Every real construction site keeps `repr`/`text` in sync
            // (`Literal`'s tuple fields have no runtime enforcement of
            // that, since neither `Literal` nor `NumberRepr` can carry
            // private fields as a public enum) -- this debug-only check
            // catches a hand-built mismatch in tests/debug builds rather
            // than silently trusting `repr` the way release builds still
            // do, restoring some of what `from_number_literal_boxed`'s
            // unconditional re-parse used to guarantee for free.
            Literal::NumberLiteral(repr, text) => {
                // #2936: a `Literal` carries no mode, and the two modes read
                // a >17-significant-digit float differently, so either
                // mode's parse is a match. A parsed NaN spliced back as a
                // literal (`--argjson x NaN`, #3309) has no number spelling:
                // its text is jq's printing of it.
                debug_assert!(
                    Some(repr) == parse_i64_or_f64_in::<JqSemantics>(&text)
                        || Some(repr) == parse_i64_or_f64_in::<YqSemantics>(&text)
                        || matches!(repr, NumberRepr::Float(f) if is_nan_instance(f) && text == "null")
                        // #2802: a YAML integer spelled `0x1f`, `0o17`, `01`, `+5` or `0x-54`.
                        || matches!(repr, NumberRepr::Int(n)
                            if crate::yaml::spelled_int_value(&text) == Some(n))
                        // #1071: a YAML document's `.inf`/`.NaN` is not JSON number text.
                        || matches!(repr, NumberRepr::Float(f)
                            if crate::yaml::nonfinite_literal_value(&text)
                                .is_some_and(|v| v.is_nan() == f.is_nan() && (v.is_nan() || v == f))),
                    "Literal::NumberLiteral's repr {repr:?} doesn't match a fresh parse of its own text {text:?} under either mode"
                );
                Self::NumberLiteral(repr, text.into())
            }
            Literal::Int(n) => Self::Int(n),
            Literal::Float(f) => Self::Float(f),
            Literal::String(s) => Self::String(s),
        }
    }
}

impl From<bool> for OwnedValue {
    fn from(b: bool) -> Self {
        Self::Bool(b)
    }
}

impl From<i64> for OwnedValue {
    fn from(n: i64) -> Self {
        Self::Int(n)
    }
}

impl From<f64> for OwnedValue {
    fn from(f: f64) -> Self {
        Self::Float(f)
    }
}

impl From<String> for OwnedValue {
    fn from(s: String) -> Self {
        Self::String(s.into())
    }
}

impl From<&str> for OwnedValue {
    fn from(s: &str) -> Self {
        Self::String(s.to_string().into())
    }
}

impl<T: Into<Self>> From<Vec<T>> for OwnedValue {
    fn from(arr: Vec<T>) -> Self {
        Self::Array(arr.into_iter().map(Into::into).collect())
    }
}

/// The most nodes [`OwnedValue::reaches_nan_literal`] visits without remembering any before it
/// starts again with the memo (#8419).
const NAN_LITERAL_PLAIN_VISITS: usize = 1 << 16;

#[cfg(test)]
std::thread_local! {
    /// The nodes [`OwnedValue::reaches_nan_literal`]'s memo walk has visited on this thread (#8419).
    static NAN_LITERAL_WALK_VISITS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
    /// The nodes its plain walk has visited on this thread.
    static NAN_LITERAL_PLAIN_WALK_VISITS: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

#[cfg(test)]
mod tests {
    /// #7946: the bridge's sharing walk stops past its cap however the value spreads, wide or
    /// deep, or one shared part placed many times, and a value built by sharing is settled far
    /// below it, its written count doubling with each level while it holds a few more nodes, built
    /// by placing one part twice or by two windows on one array.
    #[test]
    fn written_and_held_nodes_stops_at_its_cap_7946() {
        let wide = OwnedValue::Array(
            (0..1_000_000i64)
                .map(OwnedValue::Int)
                .collect::<Vec<_>>()
                .into(),
        );
        assert_eq!(wide.written_and_held_nodes(4096), None);
        assert_eq!(
            wide.written_and_held_nodes(u64::MAX),
            Some((1_000_001, 1_000_001))
        );
        let mut deep = OwnedValue::Null;
        for _ in 0..300 {
            let mut items: Vec<OwnedValue> = (0..20i64).map(OwnedValue::Int).collect();
            items.push(deep);
            deep = OwnedValue::Array(items.into());
        }
        assert_eq!(deep.written_and_held_nodes(4096), None);
        assert_eq!(
            deep.written_and_held_nodes(u64::MAX),
            Some((300 * 21 + 1, 300 * 21 + 1))
        );
        let mut dag = OwnedValue::Int(0);
        for _ in 0..40 {
            dag = OwnedValue::Array(vec![dag.clone(), dag].into());
        }
        // 2^40 leaves and 2^40 - 1 arrays written; 40 arrays and the bottom one's two leaves held.
        assert_eq!(dag.written_and_held_nodes(4096), Some(((1 << 41) - 1, 42)));
        // `reduce range(40) as $i (0; [., 1] | [.[0:2], .[0:1]])` (#7946's review): two windows on
        // one storage are two nodes, and the element they share is walked once, not once per
        // window. Written: `W(k) = 1 + (1 + W(k-1) + 1) + (1 + W(k-1))`, so `5 * 2^k - 4`. Held,
        // per level: the outer array, the two windows, the `1`; and the bottom `0`.
        let mut sliced = OwnedValue::Int(0);
        for _ in 0..40 {
            let pair = ArrayVec::from(vec![sliced, OwnedValue::Int(1)]);
            sliced = OwnedValue::Array(
                vec![
                    OwnedValue::Array(pair.slice(0..2)),
                    OwnedValue::Array(pair.slice(0..1)),
                ]
                .into(),
            );
        }
        assert_eq!(
            sliced.written_and_held_nodes(4096),
            Some((5 * (1 << 40) - 4, 4 * 40 + 1))
        );
        // One shared part placed a million times is a million visits, past the cap, though it
        // holds two nodes.
        let one = OwnedValue::Array(vec![OwnedValue::Int(1)].into());
        let placed = OwnedValue::Array(vec![one; 1_000_000].into());
        assert_eq!(placed.written_and_held_nodes(4096), None);
        assert_eq!(
            placed.written_and_held_nodes(u64::MAX),
            Some((1 + 2 * 1_000_000, 3))
        );
    }

    /// #8419: [`OwnedValue::reaches_nan_literal`] visits each shared storage once, so a value whose
    /// spelled-out tree doubles at every level costs its distinct nodes, linear in the depth,
    /// where a walk of every path visited 2^40 of them: its plain walk gives up at its budget, and
    /// the memo walk that follows visits a few nodes per level. Two windows on one storage are
    /// answered from its running counts: the window that leaves the literal out does not reach
    /// it. A small value is answered by the plain walk alone.
    #[test]
    fn reaches_nan_literal_visits_each_shared_storage_once_8419() {
        /// The answer, the plain walk's visits and the memo walk's.
        fn visits(value: &OwnedValue) -> (bool, u64, u64) {
            NAN_LITERAL_PLAIN_WALK_VISITS.with(|visits| visits.set(0));
            NAN_LITERAL_WALK_VISITS.with(|visits| visits.set(0));
            let reaches = value.reaches_nan_literal();
            (
                reaches,
                NAN_LITERAL_PLAIN_WALK_VISITS.with(core::cell::Cell::get),
                NAN_LITERAL_WALK_VISITS.with(core::cell::Cell::get),
            )
        }
        let gave_up = NAN_LITERAL_PLAIN_VISITS as u64 + 1;
        let nan = || OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".nan".into());
        // `reduce range(40) as $i (0; [., 1] | [.[0:2], .[0:1]])`: per level the outer array,
        // the two windows and the `1` (the second window from the counts), and the bottom `0`.
        let mut sliced = OwnedValue::Int(0);
        for _ in 0..40 {
            let pair = ArrayVec::from(vec![sliced, OwnedValue::Int(1)]);
            sliced = OwnedValue::Array(
                vec![
                    OwnedValue::Array(pair.slice(0..2)),
                    OwnedValue::Array(pair.slice(0..1)),
                ]
                .into(),
            );
        }
        assert_eq!(visits(&sliced), (false, gave_up, 4 * 40 + 1));
        // The literal placed after it, where the plain walk never gets to.
        let late = OwnedValue::Array(vec![sliced, nan()].into());
        assert_eq!(visits(&late), (true, gave_up, 1 + (4 * 40 + 1) + 1));
        // `[., .]` to depth 40: each level's two places share one storage, walked at the first
        // and answered from the memo at the second.
        let mut dag = OwnedValue::Int(0);
        for _ in 0..40 {
            dag = OwnedValue::Array(vec![dag.clone(), dag].into());
        }
        let late = OwnedValue::Array(vec![dag, nan()].into());
        assert_eq!(visits(&late), (true, gave_up, 1 + (2 * 40 + 1) + 1));
        // A window past the literal's element, answered by the plain walk.
        let pair = ArrayVec::from(vec![nan(), OwnedValue::Int(1)]);
        let windows = OwnedValue::Array(
            vec![
                OwnedValue::Array(pair.slice(1..2)),
                OwnedValue::Array(pair.slice(0..1)),
            ]
            .into(),
        );
        assert_eq!(visits(&windows), (true, 5, 0));
        let past = OwnedValue::Array(vec![OwnedValue::Array(pair.slice(1..2))].into());
        assert_eq!(visits(&past), (false, 3, 0));
        // The same windows past the plain walk's budget, so the memo walk answers them from the
        // block's running counts: a window starting past the literal does not reach it, though
        // the counts up to its length, and up to the block's end, do; one starting at it does.
        let padding = OwnedValue::Array(
            (0..NAN_LITERAL_PLAIN_VISITS as i64)
                .map(OwnedValue::Int)
                .collect::<Vec<_>>()
                .into(),
        );
        let block = ArrayVec::from(vec![nan(), OwnedValue::Int(1), OwnedValue::Int(2)]);
        let padded = |window: ArrayVec| {
            OwnedValue::Array(vec![padding.clone(), OwnedValue::Array(window)].into())
        };
        // The top, the padding and its elements, the window, and the block's three elements.
        let memo = 1 + (1 + NAN_LITERAL_PLAIN_VISITS as u64) + 1 + 3;
        assert_eq!(visits(&padded(block.slice(1..2))), (false, gave_up, memo));
        assert_eq!(visits(&padded(block.slice(1..3))), (false, gave_up, memo));
        assert_eq!(visits(&padded(block.slice(0..2))), (true, gave_up, memo));
    }

    /// #7287: `parse_i64_exact` is `str::parse::<i64>().ok()` over every spelling a number funnel
    /// hands it: signs, leading zeros, the `i64` bounds and one past them, fractions, exponents,
    /// YAML's spelled integers (`0x1f`, `0o17`, `1_000`, `+5`), the non-finite words and stray
    /// bytes, plus every string of up to three bytes over a small alphabet.
    #[test]
    fn parse_i64_exact_matches_from_str() {
        let fixed = [
            "",
            "+",
            "-",
            "0",
            "-0",
            "+0",
            "00",
            "007",
            "-007",
            "1",
            "-1",
            "+1",
            "42",
            "9223372036854775807",
            "-9223372036854775808",
            "9223372036854775808",
            "-9223372036854775809",
            "+9223372036854775807",
            "99999999999999999999",
            "18446744073709551616",
            "0000000000000000000000000001",
            "1.0",
            "1.",
            ".5",
            "-.5",
            "3.141593",
            "1e2",
            "1E2",
            "1e+2",
            "-1e-2",
            "1_000",
            "0x1f",
            "0o17",
            "0b101",
            "+-5",
            "-+5",
            "--5",
            "++5",
            " 5",
            "5 ",
            "5\n",
            ".inf",
            "-.inf",
            ".nan",
            "nan",
            "inf",
            "Infinity",
            "1\u{0663}",
            "١",
            "12a",
            "a12",
        ];
        for s in fixed {
            assert_eq!(super::parse_i64_exact(s), s.parse::<i64>().ok(), "{s:?}");
        }
        let alphabet = ['0', '1', '9', '-', '+', '.', 'e', 'x', '_', ' '];
        let mut checked = 0usize;
        for a in alphabet {
            for b in alphabet {
                for c in alphabet {
                    for s in [a.to_string(), format!("{a}{b}"), format!("{a}{b}{c}")] {
                        assert_eq!(super::parse_i64_exact(&s), s.parse::<i64>().ok(), "{s:?}");
                        checked += 1;
                    }
                }
            }
        }
        assert_eq!(checked, 3000);
    }

    use super::*;

    /// #7453: a negated literal's repr is the parse of its negated spelling,
    /// and a decimal zero negates to positive zero whatever its sign.
    #[test]
    fn negated_literal_repr_matches_its_spelling_7453() {
        for text in [
            "1",
            "-1",
            "0",
            "-0",
            "00",
            "1.500",
            "-1.500",
            "1e-400",
            "-1e-400",
            "0.0",
            "-0.0",
            "0e5",
            "007",
            "9007199254740993",
            "-9223372036854775808",
            "9223372036854775807",
            // #7725: 2^63 is a `Float` whose negation is spelled `i64::MIN`.
            "9223372036854775808",
            "0009223372036854775808",
            "9223372036854775809",
            "-9223372036854775809",
            "9223372036854775808.0",
            "9.223372036854775808e18",
            "18446744073709551616",
            "1e1000",
            "-1E1000",
        ] {
            let repr = parse_i64_or_f64_in::<JqSemantics>(text).unwrap();
            let (negated, spelled) = jq_negated_literal(repr, text).unwrap();
            assert_eq!(
                Some(negated),
                parse_i64_or_f64_in::<JqSemantics>(&spelled),
                "{text}"
            );
            let zero = literal_rounds_to_zero(literal_magnitude(text));
            if zero {
                assert!(!spelled.starts_with('-'), "{text} -> {spelled}");
            } else {
                assert_ne!(
                    spelled.starts_with('-'),
                    text.starts_with('-'),
                    "{text} -> {spelled}"
                );
            }
        }
        assert_eq!(
            jq_negated_literal(NumberRepr::Float(f64::NAN), "null"),
            None
        );
    }

    /// #2429/#3506: the subarray search counts overlapping matches, answers
    /// `[]` (never `null`) for an empty needle, a miss, or a needle longer
    /// than the haystack, and compares elements the way `==` does.
    #[test]
    fn subarray_indices_is_jvs_array_indexes_2429() {
        let arr =
            |v: &[i64]| -> Vec<OwnedValue> { v.iter().map(|n| OwnedValue::Int(*n)).collect() };
        let idx = |hay: &[OwnedValue], needle: &[OwnedValue]| {
            subarray_indices::<JqSemantics>(hay, needle).to_json()
        };
        assert_eq!(idx(&arr(&[1, 2, 1, 2]), &arr(&[1, 2])), "[0,2]");
        assert_eq!(idx(&arr(&[1, 1, 1]), &arr(&[1, 1])), "[0,1]");
        assert_eq!(idx(&arr(&[1, 2]), &arr(&[])), "[]");
        assert_eq!(idx(&arr(&[]), &arr(&[])), "[]");
        assert_eq!(idx(&arr(&[1, 2]), &arr(&[3])), "[]");
        assert_eq!(idx(&arr(&[1, 2]), &arr(&[1, 2, 3])), "[]");
        // Numeric equality, not representation: `2.0` matches `2`.
        assert_eq!(idx(&[OwnedValue::Float(2.0)], &arr(&[2])), "[0]");
        // Containers compare deeply; a NaN matches nothing, itself included.
        let nested = vec![OwnedValue::array_from(arr(&[1]))];
        assert_eq!(idx(&nested, &nested.clone()), "[0]");
        let nan = vec![OwnedValue::Float(f64::NAN)];
        assert_eq!(idx(&nan, &nan.clone()), "[]");
    }

    /// #3453: `index` and `rindex` read the first and last position, so the
    /// positions come lazily and from either end.
    #[test]
    fn subarray_positions_run_from_both_ends_3453() {
        let arr =
            |v: &[i64]| -> Vec<OwnedValue> { v.iter().map(|n| OwnedValue::Int(*n)).collect() };
        let hay = arr(&[1, 1, 1, 2]);
        let needle = arr(&[1, 1]);
        let mut it = subarray_positions::<JqSemantics>(&hay, &needle);
        assert_eq!(it.next(), Some(0));
        assert_eq!(it.next_back(), Some(1));
        assert_eq!(it.next(), None);
        // No window to try: an empty needle, or one longer than the haystack.
        assert_eq!(subarray_positions::<JqSemantics>(&hay, &[]).next(), None);
        let long = arr(&[1, 1, 1, 2, 3]);
        assert_eq!(subarray_positions::<JqSemantics>(&hay, &long).next(), None);
        // A needle exactly the haystack's length has the single window `0`.
        assert_eq!(
            subarray_positions::<JqSemantics>(&hay, &hay).collect::<Vec<_>>(),
            [0]
        );
    }

    /// The promote-on-bind wrappers (#3191) cost nothing in layout: a
    /// `SharableString` is exactly a `String` (the `Owned | Shared` tag
    /// rides `String`'s capacity niche) and a `SharableLiteral` exactly a
    /// `Box<str>` (the tag rides the thin `Rc`'s null niche). If either
    /// grew, `OwnedValue` would grow with it -- `Rc<str>` for the spelling
    /// would make it 40 -- and every element would pay.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn sharable_scalars_are_the_size_of_what_they_replace_3191() {
        assert_eq!(
            core::mem::size_of::<SharableString>(),
            core::mem::size_of::<String>()
        );
        assert_eq!(
            core::mem::size_of::<SharableLiteral>(),
            core::mem::size_of::<Box<str>>()
        );
    }

    /// A string is inline until promoted, and has no identity to report
    /// while it is: a clone is a copy, and `ptr_eq` is `false` even against
    /// itself. Promotion makes every later clone the same storage.
    #[test]
    fn sharable_string_shares_only_once_promoted_3191() {
        let mut s = SharableString::from("abc");
        assert!(!s.is_shared());
        assert!(!s.ptr_eq(&s.clone()));
        assert!(!s.ptr_eq(&s));
        s.promote();
        assert!(s.is_shared());
        let t = s.clone();
        assert!(s.ptr_eq(&t));
        assert_eq!(s, t);
        // An equal string promoted separately is different storage -- jq's
        // two `"s"` literals are two `jv`s.
        let mut u = SharableString::from("abc");
        u.promote();
        assert!(!s.ptr_eq(&u));
        assert_eq!(s, u);
        // Promoting twice keeps the storage.
        let mut v = t.clone();
        v.promote();
        assert!(v.ptr_eq(&s));
    }

    /// A write through a shared handle copies once and leaves that handle
    /// inline -- the written string is fresh storage, as `. + ""` is in jq
    /// -- while the other handle keeps the original. A write through the
    /// *last* handle copies nothing.
    #[test]
    fn sharable_string_write_unshares_3191() {
        use crate::jq::share_stats::{self, Kind};

        let mut s = SharableString::from("abc");
        s.promote();
        let held = s.clone();
        let ((), recorded) = share_stats::measure(|| s.push('d'));
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0.kind, Kind::StringCopy);
        assert_eq!(s, "abcd");
        assert_eq!(held, "abc");
        assert!(!s.is_shared());
        assert!(!s.ptr_eq(&held));

        let mut last = held;
        let ((), recorded) = share_stats::measure(|| last.push('!'));
        assert!(recorded.is_empty(), "{recorded:?}");
        assert_eq!(last, "abc!");
        assert!(!last.is_shared());
    }

    /// `into_string` moves when it can and copies (recorded) when another
    /// handle still holds the storage.
    #[test]
    fn sharable_string_into_string_moves_unless_shared_3191() {
        use crate::jq::share_stats::{self, Kind};

        let (inline, recorded) = share_stats::measure(|| SharableString::from("a").into_string());
        assert_eq!(inline, "a");
        assert!(recorded.is_empty(), "{recorded:?}");

        let mut s = SharableString::from("b");
        s.promote();
        let (unique, recorded) = share_stats::measure(|| s.into_string());
        assert_eq!(unique, "b");
        assert!(recorded.is_empty(), "{recorded:?}");

        let mut s = SharableString::from("c");
        s.promote();
        let held = s.clone();
        let (copied, recorded) = share_stats::measure(|| String::from(s));
        assert_eq!(copied, "c");
        assert_eq!(recorded[0].0.kind, Kind::StringCopy);
        assert!(held.is_shared());
    }

    /// Promoting a heap-backed (`> INLINE_STRING_CAP`) `SharableString` moves its `String` into
    /// `Rc<String>` (`TAG_SHARED_BUF`) without copying its bytes, so `into_string()` / `push_str()`
    /// on a uniquely-owned handle reclaims the exact buffer and spare capacity in O(1) amortized
    /// time (#7610, #8917).
    #[test]
    fn sharable_string_heap_promote_moves_without_copy_8917() {
        use crate::jq::share_stats::{self, Kind};

        let mut raw = String::with_capacity(256);
        raw.push_str("0123456789abcdefghijklmnopqrstuvwxyz");
        let orig_ptr = raw.as_ptr();
        let mut s = SharableString::from(raw);
        assert!(!s.is_shared());
        assert!(!s.is_aliased());
        assert_eq!(s.as_ptr(), orig_ptr);

        // Promote moves the existing String into Rc<String> with zero byte copy.
        s.promote();
        assert!(s.is_shared());
        assert!(!s.is_aliased());
        assert_eq!(s.as_ptr(), orig_ptr);

        // Second promote is a no-op preserving storage identity.
        let alias = s.clone();
        assert!(s.is_aliased());
        assert!(alias.is_aliased());
        assert!(s.ptr_eq(&alias));
        let mut alias2 = alias.clone();
        alias2.promote();
        assert!(alias2.ptr_eq(&s));
        assert_eq!(alias2.as_str(), s.as_str());

        // Distinct promoted long string and promoted inline string are never ptr_eq.
        let mut other_long = SharableString::from("0123456789abcdefghijklmnopqrstuvwxyz");
        other_long.promote();
        assert!(!s.ptr_eq(&other_long));
        let mut short_p = SharableString::from("short");
        short_p.promote();
        assert!(!s.ptr_eq(&short_p));
        assert!(!short_p.ptr_eq(&s));

        // Aliased into_string copies and records StringCopy.
        let (copied, recorded) = share_stats::measure(|| alias2.into_string());
        assert_eq!(copied, "0123456789abcdefghijklmnopqrstuvwxyz");
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0.kind, Kind::StringCopy);
        drop(alias);
        assert!(!s.is_aliased());

        // Unique push_str mutates the Rc<String> in place (keeping TAG_SHARED_BUF so repeated
        // push_str + promote / Dup cycles do zero Rc allocations), preserving the 256-byte buffer.
        let ((), recorded) = share_stats::measure(|| {
            s.push_str("!");
        });
        assert!(recorded.is_empty(), "{recorded:?}");
        assert!(s.is_shared());
        assert!(!s.is_aliased());
        assert_eq!(s.as_ptr(), orig_ptr);
        assert_eq!(s.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!");

        // Aliased push_str copies (recording StringCopy), unshares, and leaves the alias intact.
        let alias = s.clone();
        assert!(s.is_aliased());
        let ((), recorded) = share_stats::measure(|| s.push_str("?"));
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0.kind, Kind::StringCopy);
        assert!(!s.is_shared());
        assert!(!s.ptr_eq(&alias));
        assert_eq!(s.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!?");
        assert_eq!(alias.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!");

        // Dropping `s` leaves `alias` uniquely owning the original 256-byte Rc<String>; another
        // push_str + promote reuses it in place and into_string reclaims its full capacity.
        let mut s = alias;
        assert!(!s.is_aliased());
        let ((), recorded) = share_stats::measure(|| {
            s.push_str("#");
            s.promote();
        });
        assert!(recorded.is_empty(), "{recorded:?}");
        assert!(s.is_shared());
        assert_eq!(s.as_ptr(), orig_ptr);
        assert_eq!(s.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!#");

        // Unique into_string moves the exact buffer and preserves its capacity.
        let (reclaimed, recorded) = share_stats::measure(|| s.into_string());
        assert!(recorded.is_empty(), "{recorded:?}");
        assert_eq!(reclaimed.as_ptr(), orig_ptr);
        assert!(reclaimed.capacity() >= 256);
    }

    /// Exercises `TAG_SHARED_BUF` (`0x81`) and `Heap` across every mutating operation,
    /// reallocation past initial capacity, `FieldMap`/`ObjectMapOf` storage, and panic unwind
    /// inside `with_mut_string` so Miri (Stacked Borrows and Tree Borrows) covers every path
    /// (#8917).
    #[test]
    fn sharable_string_shared_buf_full_lifecycle_and_panic_safety_8917() {
        let mut s = SharableString::from("012345678901234567890123456789");
        s.promote();
        assert!(s.is_shared());
        assert!(!s.is_aliased());

        // Grow past initial capacity (forces Vec/String reallocation inside Rc<String>).
        for _ in 0..8 {
            s.push_str("abcdefghij0123456789");
        }
        s.push('!');
        assert!(s.is_shared());
        assert_eq!(s.len(), 30 + 160 + 1);

        // reserve, truncate, clear, and re-populate on unique 0x81.
        s.reserve(512);
        s.truncate(40);
        assert_eq!(s.len(), 40);
        assert!(s.is_shared());
        s.clear();
        assert_eq!(s.as_str(), "");
        assert!(s.is_shared());
        s.push_str("repopulated_beyond_inline_sso_capacity_24_bytes");
        assert!(s.is_shared());
        assert_eq!(
            s.as_str(),
            "repopulated_beyond_inline_sso_capacity_24_bytes"
        );

        // Aliased clear / truncate / reserve copy-on-write without touching the alias.
        let alias = s.clone();
        assert!(s.ptr_eq(&alias));
        s.truncate(11);
        assert!(!s.is_shared());
        assert!(!s.ptr_eq(&alias));
        assert_eq!(s.as_str(), "repopulated");
        assert_eq!(
            alias.as_str(),
            "repopulated_beyond_inline_sso_capacity_24_bytes"
        );
        drop(s);

        // Panic inside `with_mut_string` on unique `TAG_SHARED_BUF` restores the `Rc<String>`
        // cleanly with no leak or double-free.
        let mut panic_shared = alias;
        assert!(panic_shared.is_shared() && !panic_shared.is_aliased());
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            panic_shared.with_mut_string(|buf| {
                buf.push_str("_before_panic");
                panic!("intentional unwind on TAG_SHARED_BUF");
            });
        }));
        assert!(res.is_err());
        assert!(panic_shared.is_shared());
        assert_eq!(
            panic_shared.as_str(),
            "repopulated_beyond_inline_sso_capacity_24_bytes_before_panic"
        );

        // Panic inside `with_mut_string` on `Heap` restores `HeapStringParts` cleanly.
        let mut panic_heap = SharableString::from("heap_string_exceeding_23_byte_inline_limit");
        assert!(!panic_heap.is_shared());
        let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            panic_heap.with_mut_string(|buf| {
                buf.push_str("_reallocated_payload_01234567890123456789");
                panic!("intentional unwind on Heap");
            });
        }));
        assert!(res.is_err());
        assert!(!panic_heap.is_shared());
        assert_eq!(
            panic_heap.as_str(),
            "heap_string_exceeding_23_byte_inline_limit_reallocated_payload_01234567890123456789"
        );

        // FieldMap / ObjectMapOf holding promoted `0x81` keys (`> 23B`) and values.
        let mut k1 = SharableString::from("long_object_key_one_exceeding_23_bytes");
        k1.promote();
        let mut k2 = SharableString::from("long_object_key_two_exceeding_23_bytes");
        k2.promote();
        let mut obj = ObjectMapOf::new();
        obj.insert_shared(k1.clone(), OwnedValue::String(panic_shared.clone()));
        obj.insert_shared(k2.clone(), OwnedValue::String(panic_heap));
        let mut obj2 = obj.clone();
        obj2.own_keys();
        assert_eq!(obj.len(), 2);
        assert_eq!(obj2.len(), 2);
        assert_eq!(
            obj.get(k1.as_str()),
            Some(&OwnedValue::String(panic_shared.clone()))
        );
        assert!(obj2.shift_remove(k1.as_str()).is_some());
        drop(obj2);
        drop(obj);
        assert_eq!(
            panic_shared.into_string(),
            "repopulated_beyond_inline_sso_capacity_24_bytes_before_panic"
        );
    }

    /// `SharableString` stands in for `String` wherever one was, so its
    /// conversions, comparisons and borrows must all agree with `String`'s
    /// -- promoted or not (#3191).
    #[test]
    fn sharable_string_stands_in_for_string_3191() {
        use core::borrow::Borrow;

        assert_eq!(SharableString::new(), "");
        assert_eq!(SharableString::default(), SharableString::from(""));

        let a = SharableString::from("a");
        let b = SharableString::from("b");
        assert_eq!(a.partial_cmp(&b), Some(core::cmp::Ordering::Less));
        assert_eq!(b.partial_cmp(&a), Some(core::cmp::Ordering::Greater));
        assert_eq!(a.partial_cmp(&a.clone()), Some(core::cmp::Ordering::Equal));

        let as_ref: &str = a.as_ref();
        assert_eq!(as_ref, "a");
        let borrowed: &str = Borrow::<str>::borrow(&a);
        assert_eq!(borrowed, "a");

        let owned = String::from("x");
        assert_eq!(SharableString::from(&owned), "x");
        assert_eq!(SharableString::from(Cow::Borrowed("y")), "y");
        assert_eq!(SharableString::from(Cow::<str>::Owned("z".into())), "z");
        assert_eq!(SharableString::from(Box::<str>::from("w")), "w");
        assert_eq!(SharableString::from('c'), "c");

        assert_eq!("a", a);
        assert_ne!("a", b);
        assert_eq!(*"a", a);
        assert_ne!(*"a", b);
        assert_eq!(a, *"a");
        assert_eq!(a, "a");
        let same = String::from("a");
        assert_eq!(a, same);
    }

    /// The number-spelling twin borrows as a `str` like the `Box<str>` it
    /// replaced (#3191).
    #[test]
    fn sharable_literal_borrows_as_str_3191() {
        use core::borrow::Borrow;

        let l = SharableLiteral::from("1.0");
        let as_ref: &str = l.as_ref();
        assert_eq!(as_ref, "1.0");
        let borrowed: &str = Borrow::<str>::borrow(&l);
        assert_eq!(borrowed, "1.0");
    }

    /// The number-spelling twin: inline until promoted, one storage for
    /// every clone after, and `into_boxed` copies only while shared.
    #[test]
    fn sharable_literal_shares_only_once_promoted_3191() {
        use crate::jq::share_stats::{self, Kind};

        let mut l = SharableLiteral::from("1.0");
        assert!(!l.is_shared());
        assert!(!l.ptr_eq(&l.clone()));
        l.promote();
        let m = l.clone();
        assert!(l.ptr_eq(&m));
        assert!(m.is_shared());
        assert_eq!(&*m, "1.0");
        assert_eq!(l, m);
        let (boxed, recorded) = share_stats::measure(|| Box::<str>::from(l));
        assert_eq!(&*boxed, "1.0");
        assert_eq!(recorded[0].0.kind, Kind::LiteralCopy);
        let (boxed, recorded) = share_stats::measure(|| m.into_boxed());
        assert_eq!(&*boxed, "1.0");
        assert!(recorded.is_empty(), "{recorded:?}");
    }

    /// `SharableLiteral` stores spellings up to 14 bytes inline and longer spellings in a
    /// single thin heap allocation, while preserving identical value, `promote`/`ptr_eq`,
    /// `Clone`, and `into_boxed` semantics across the inline/heap boundary.
    #[test]
    fn sharable_literal_inline_and_heap_boundary() {
        use crate::jq::share_stats::{self, Kind};

        let samples = [
            "",
            "0",
            "-123456.789",
            "12345678901234",  // exactly INLINE_LITERAL_CAP (14)
            "123456789012345", // INLINE_LITERAL_CAP + 1 (15) -> ThinBoxStr
            "0.1234567890123456789012345678901234567890",
            "−12345678901234", // multibyte UTF-8 (> 14 bytes)
        ];

        for &text in &samples {
            let from_str = SharableLiteral::from(text);
            let from_box = SharableLiteral::from(Box::<str>::from(text));
            let from_string = SharableLiteral::from(String::from(text));
            assert_eq!(&*from_str, text);
            assert_eq!(from_str, from_box);
            assert_eq!(from_str, from_string);
            assert_eq!(format!("{from_str}"), text);
            assert_eq!(format!("{from_str:?}"), format!("{text:?}"));
            assert!(!from_str.is_shared());
            assert!(!from_str.ptr_eq(&from_str.clone()));
            assert_eq!(
                matches!(*from_str.0, SharableLiteralInner::Inline { .. }),
                text.len() <= INLINE_LITERAL_CAP
            );

            // Unpromoted into_boxed yields the exact text without recording a shared copy.
            let (boxed, recorded) = share_stats::measure(|| from_box.into_boxed());
            assert_eq!(&*boxed, text);
            assert!(recorded.is_empty(), "{recorded:?}");

            // Promote from both Inline and Owned(ThinBoxStr) -> Shared.
            let mut promoted = from_str;
            promoted.promote();
            assert!(promoted.is_shared());
            let alias = promoted.clone();
            assert!(promoted.ptr_eq(&alias));
            assert_eq!(&*alias, text);

            // Second promote is a no-op and preserves identity.
            let mut alias2 = alias.clone();
            alias2.promote();
            assert!(alias2.ptr_eq(&promoted));
            drop(alias2);

            let (boxed, recorded) = share_stats::measure(|| promoted.into_boxed());
            assert_eq!(&*boxed, text);
            assert_eq!(recorded.len(), 1);
            assert_eq!(recorded[0].0.kind, Kind::LiteralCopy);

            let (boxed, recorded) = share_stats::measure(|| alias.into_boxed());
            assert_eq!(&*boxed, text);
            assert!(recorded.is_empty(), "{recorded:?}");
        }
    }

    /// `parse_i64_exact` fast path (<= 18 digits) and checked fallback (> 18 digits) agree
    /// with `str::parse::<i64>()` across all boundary cases.
    #[test]
    fn parse_i64_exact_boundaries() {
        let cases = [
            "",
            "-",
            "+",
            "0",
            "-0",
            "+0",
            "42",
            "-42",
            "999999999999999999",
            "-999999999999999999",
            "+999999999999999999",
            "1000000000000000000",
            "-1000000000000000000",
            "9223372036854775807",
            "9223372036854775808",
            "-9223372036854775808",
            "-9223372036854775809",
            "00000000000000000042",
            "-00000000000000000042",
            "3.14",
            "1e5",
            "123abc",
        ];
        for s in cases {
            assert_eq!(parse_i64_exact(s), s.parse::<i64>().ok(), "input: {s:?}");
        }
    }

    /// `shares_storage_with` reads the promoted storage of a string and a
    /// number spelling (#3191), and never answers `true` for storage a bind
    /// did not promote, nor across kinds.
    #[test]
    fn shares_storage_with_reads_promoted_scalars_3191() {
        let inline = OwnedValue::string("s");
        assert!(!inline.shares_storage_with(&inline.clone()));

        let mut s = OwnedValue::string("s");
        let OwnedValue::String(inner) = &mut s else {
            unreachable!() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- built as a string on the line above (#3191)"
        };
        inner.promote();
        assert!(s.shares_storage_with(&s.clone()));
        assert!(!s.shares_storage_with(&OwnedValue::string("s")));

        let mut n = OwnedValue::NumberLiteral(NumberRepr::Int(5), "5".into());
        assert!(!n.shares_storage_with(&n.clone()));
        let OwnedValue::NumberLiteral(_, spelling) = &mut n else {
            unreachable!() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- built as a number literal on the line above (#3191)"
        };
        spelling.promote();
        assert!(n.shares_storage_with(&n.clone()));
        assert!(!n.shares_storage_with(&OwnedValue::Int(5)));
        assert!(!n.shares_storage_with(&s));
    }

    /// `jv_identical` (#5223) on every kind: computed numbers by their double's
    /// bits, a literal never against a computed number, promoted scalars and
    /// containers by storage, and `null`/booleans by kind and value.
    #[test]
    fn jv_identical_on_every_kind_5223() {
        let two = OwnedValue::Int(2);
        assert!(jv_identical(&two, &OwnedValue::Float(2.0)));
        assert!(!jv_identical(
            &OwnedValue::Float(0.0),
            &OwnedValue::Float(-0.0)
        ));
        assert!(!jv_identical(&two, &OwnedValue::Int(3)));

        let mut spelling = SharableLiteral::from("2");
        spelling.promote();
        let literal = OwnedValue::NumberLiteral(NumberRepr::Int(2), spelling);
        assert!(jv_identical(&literal, &literal.clone()));
        assert!(!jv_identical(&literal, &two));
        let twin = OwnedValue::NumberLiteral(NumberRepr::Int(2), "2".into());
        assert!(!jv_identical(&literal, &twin));

        let mut text = SharableString::from("s");
        text.promote();
        let text = OwnedValue::String(text);
        assert!(jv_identical(&text, &text.clone()));
        assert!(!jv_identical(&text, &OwnedValue::string("s")));

        let array = OwnedValue::Array(vec![OwnedValue::Null].into());
        assert!(jv_identical(&array, &array.clone()));
        assert!(!jv_identical(
            &array,
            &OwnedValue::Array(vec![OwnedValue::Null].into())
        ));

        assert!(jv_identical(&OwnedValue::Null, &OwnedValue::Null));
        assert!(jv_identical(
            &OwnedValue::Bool(true),
            &OwnedValue::Bool(true)
        ));
        assert!(!jv_identical(
            &OwnedValue::Bool(true),
            &OwnedValue::Bool(false)
        ));
        assert!(!jv_identical(&OwnedValue::Null, &OwnedValue::Bool(false)));
    }

    /// A promoted document gives each node one identity (#5223, D5.1): the
    /// same node reached twice is identical, equal scalars from different
    /// places are not, the containers keep their storage, and the document
    /// prints exactly as before.
    #[test]
    fn promote_identities_gives_each_document_node_one_identity_5223() {
        let json = br#"{"a":"s","b":"s","c":1,"d":1,"e":[1.0,"s"]}"#;
        let index = crate::json::JsonIndex::build(json);
        let mut doc = crate::jq::eval_generic::to_owned::<crate::jq::JqSemantics, _>(
            &index.root(json).value(),
        )
        .expect("a valid document");
        let before = doc.to_json_jq_preserve();
        let e_storage = doc.as_object().expect("an object")["e"].clone();
        doc.promote_identities(true);
        assert_eq!(doc.to_json_jq_preserve(), before);

        let map = doc.as_object().expect("an object");
        for key in ["a", "c"] {
            assert!(jv_identical(&map[key], &map[key].clone()), "{key}");
        }
        assert!(!jv_identical(&map["a"], &map["b"]));
        assert!(!jv_identical(&map["c"], &map["d"]));
        assert!(!jv_identical(&map["c"], &OwnedValue::Int(1)));
        let items = map["e"].as_array().expect("an array");
        assert!(jv_identical(&items[0], &items[0].clone()));
        assert!(jv_identical(&items[1], &items[1].clone()));
        assert!(!jv_identical(&items[1], &map["a"]));
        // A clone taken before promotion shares the array's storage with the
        // tree, so `make_mut` copied it; the promoted tree has its own.
        assert!(!jv_identical(&map["e"], &e_storage));
    }

    /// #7401: every object's keys get storage of their own, and a key the
    /// reader shared between sibling records (#7260) is split, so a key is
    /// identical to itself and to nothing in another object.
    #[test]
    fn promote_identities_gives_each_objects_keys_their_own_storage_7401() {
        let mut doc = crate::jq::parse_plain(r#"[{"a":1,"b":2},{"a":3,"b":4}]"#).expect("plain");
        let records = doc.as_array().expect("an array");
        let key = |i: usize| {
            records[i]
                .as_object()
                .expect("an object")
                .key_at(0)
                .cloned()
        };
        let (first, second) = (key(0).expect("a key"), key(1).expect("a key"));
        assert!(first.ptr_eq(&second), "the reader shares a sibling's key");

        let before = doc.to_json_jq_preserve();
        doc.promote_identities(true);
        assert_eq!(doc.to_json_jq_preserve(), before);
        let records = doc.as_array().expect("an array");
        let keys: Vec<&SharableString> = records
            .iter()
            .flat_map(|r| r.as_object().expect("an object").iter_stored())
            .map(|(k, _)| k)
            .collect();
        assert_eq!(keys.len(), 4);
        for (i, a) in keys.iter().enumerate() {
            assert!(a.is_shared(), "key {i} has storage");
            assert!(a.ptr_eq(&(*a).clone()), "key {i} is itself");
            for (j, b) in keys.iter().enumerate().skip(i + 1) {
                assert!(!a.ptr_eq(b), "keys {i} and {j} are distinct");
            }
        }
    }

    /// #3000: the whole point of [`ObjectMap`] is that `OwnedValue` stops
    /// paying `IndexMap`'s 72 inline bytes on *every* value. Pinned so a
    /// future variant that reintroduces a wide payload can't silently undo
    /// it -- every `Vec<OwnedValue>` element, every map entry and every
    /// bare `Null` costs this.
    ///
    /// 32 is `NumberLiteral(NumberRepr, SharableLiteral)` -- 16 + 16 (the
    /// spelling is a `Box<str>`'s size, #3191) -- with the
    /// discriminant packed into `NumberRepr`'s own niche; holding the object
    /// map behind a pointer is what demotes `Object` from widest arm to 8
    /// bytes (16 since #1344 added the side list for a repeated key's earlier
    /// entries, still under `NumberLiteral`'s 32). #2999 put `Array` behind a pointer as well (24 -> 8), which
    /// changes nothing here -- `NumberLiteral` was already the widest arm --
    /// and is asserted so the shape stays documented; #6659 added the window's
    /// start and length (8 -> 24), still no wider than `String`'s payload.
    /// Same 64-bit gate as the crate's other exact-size pins (`EvalError`,
    /// `Expr`): 32-bit targets shrink the pointer-sized fields.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn owned_value_is_32_bytes_because_its_containers_are_one_pointer_3000() {
        assert_eq!(
            core::mem::size_of::<OwnedValue>(),
            32,
            "size_of::<OwnedValue>() moved -- every array element, object entry and \
             scalar pays this. See #3000 before re-pinning."
        );
        // The map pointer and the repeated-key side list's (#1344): the side
        // list is in the handle, not the map's heap block, so an object that
        // repeats no key allocates exactly what it did before.
        assert_eq!(
            core::mem::size_of::<ObjectMap>(),
            2 * core::mem::size_of::<usize>(),
            "ObjectMap must stay two pointers wide -- narrow enough that Object is not \
             OwnedValue's widest arm again, and with the map as the only heap block"
        );
        // The storage pointer and the window's start and length (#6659, ADR-0029): three words,
        // the width of `String`'s payload (`SharableString`, 24), which already sits beside
        // `NumberRepr`'s niche, so the window costs `OwnedValue` nothing (the 32 above).
        assert_eq!(
            core::mem::size_of::<ArrayVec>(),
            3 * core::mem::size_of::<usize>(),
            "ArrayVec must stay a pointer and a window wide (#2999, #6659)"
        );
    }

    /// [`ObjectMap`] exists to be invisible: every way the 500-odd
    /// `OwnedValue::Object(..)` sites read or build the map has to keep
    /// working through the wrapper. One test per conversion/iteration impl,
    /// since each is the only thing standing between a call site and a
    /// compile error.
    #[test]
    fn object_map_is_transparent_to_its_callers_3000() {
        // From<IndexMap> / Deref (read side).
        let map = ObjectMap::from(IndexMap::from([
            ("a".to_string(), OwnedValue::Int(1)),
            ("b".to_string(), OwnedValue::Int(2)),
        ]));
        assert_eq!(map.len(), 2);
        assert_eq!(map.get("a"), Some(&OwnedValue::Int(1)));

        // DerefMut (write side) and Extend.
        let mut map = map;
        map.insert("c".to_string(), OwnedValue::Int(3));
        map.extend([("d".to_string(), OwnedValue::Int(4))]);
        assert_eq!(map.len(), 4);
        if let Some(v) = map.get_mut("a") {
            *v = OwnedValue::Int(10);
        }

        // IntoIterator for &ObjectMap and &mut ObjectMap.
        let keys: Vec<&str> = (&map).into_iter().map(|(k, _)| k).collect();
        assert_eq!(keys, ["a", "b", "c", "d"]);
        for (_, v) in &mut map {
            *v = OwnedValue::Int(0);
        }

        // IntoIterator for ObjectMap (owned) and FromIterator.
        let rebuilt: ObjectMap = map.clone().into_iter().collect();
        assert_eq!(rebuilt, map);

        // Round-trip back out to a bare IndexMap, both spellings.
        let plain: IndexMap<String, OwnedValue> = rebuilt.clone().into();
        assert_eq!(plain.len(), 4);
        assert_eq!(rebuilt.into_index_map(), plain);

        // `Debug` is transparent: the wrapper must not show up in `{:?}`
        // output that a downstream caller prints (it did not exist before
        // #3000, so printing it would be a change in observable behaviour).
        let one = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
        assert_eq!(
            alloc::format!("{one:?}"),
            r#"Object({"a": Int(1)})"#,
            "ObjectMap must not appear in an OwnedValue's Debug output"
        );

        // Constructors.
        assert!(ObjectMap::new().is_empty());
        assert!(ObjectMap::default().is_empty());
        let sized = ObjectMap::with_capacity(8);
        assert!(sized.is_empty());
        assert!(sized.capacity() >= 8);
    }

    /// `as_object` returns the bare collapsed view, a `&FieldMap` since #7260
    /// (a `&IndexMap` before it, #3000's promise that the boxing does not show
    /// in the signature). `as_object_mut` returns `&mut ObjectMap` since #1344
    /// so the shadow-aware mutators are reachable, and an `&mut FieldMap`
    /// annotation still compiles by deref coercion -- which is what the `let`
    /// below exercises.
    /// #7260 + inline SSO: every `to_entries` entry holds inline `"key"` and `"value"` strings
    /// with zero heap allocation and zero refcount traffic.
    #[test]
    fn entries_share_their_two_keys_7260() {
        let a = OwnedValue::entry(OwnedValue::Int(0), OwnedValue::Null);
        let b = OwnedValue::entry(OwnedValue::string("k"), OwnedValue::Bool(true));
        assert_eq!(b.to_json(), r#"{"key":"k","value":true}"#);
        let (a, b) = (a.as_object().unwrap(), b.as_object().unwrap());
        assert_eq!(a.key_at(0).unwrap().as_str(), "key");
        assert_eq!(a.key_at(1).unwrap().as_str(), "value");
        assert_eq!(b.key_at(0).unwrap().as_str(), "key");
        assert_eq!(b.key_at(1).unwrap().as_str(), "value");
        for pos in 0..2 {
            assert!(a.key_at(pos).unwrap().tag() >= TAG_INLINE_BASE);
            assert!(b.key_at(pos).unwrap().tag() >= TAG_INLINE_BASE);
        }
    }

    #[test]
    fn sharable_string_inline_sso_boundaries_and_mutations() {
        // Inline boundary: 0..=INLINE_STRING_CAP live inline; INLINE_STRING_CAP+1 spills to heap.
        for len in [0, 1, 7, 11, 15, 22, 23, 24, 25, 64] {
            let text = "a".repeat(len);
            let s = SharableString::from(text.as_str());
            assert_eq!(s.as_str(), text.as_str());
            assert_eq!(s.tag() >= TAG_INLINE_BASE, len <= INLINE_STRING_CAP);
            assert!(!s.is_shared());
            assert!(!s.is_aliased());
            let cloned = s.clone();
            assert_eq!(cloned.as_str(), text.as_str());
            assert_eq!(cloned.tag() >= TAG_INLINE_BASE, len <= INLINE_STRING_CAP);
            assert_eq!(s.into_string(), text);
        }

        // Inline push / push_str / truncate / clear / reserve transitions.
        let mut s = SharableString::new();
        assert!(s.tag() >= TAG_INLINE_BASE);
        s.push_str("hello");
        s.push(' ');
        s.push_str("world");
        assert_eq!(s.as_str(), "hello world");
        assert_eq!(s.tag() >= TAG_INLINE_BASE, 11 <= INLINE_STRING_CAP);
        s.truncate(5);
        assert_eq!(s.as_str(), "hello");
        s.push_str(&"x".repeat(INLINE_STRING_CAP));
        assert!(s.tag() < TAG_SHARED);
        assert_eq!(s.len(), 5 + INLINE_STRING_CAP);
        s.clear();
        assert_eq!(s.as_str(), "");

        // Multibyte UTF-8 inline & From<char>.
        let ch_s = SharableString::from('🦀');
        assert!(ch_s.tag() >= TAG_INLINE_BASE);
        assert_eq!(ch_s.as_str(), "🦀");

        // Promote from inline and from heap, then mutate unique vs aliased.
        let mut short_p = SharableString::from("short");
        short_p.promote();
        assert!(short_p.is_shared());
        let short_c = short_p.clone();
        assert!(short_p.ptr_eq(&short_c));
        assert!(short_p.is_aliased());
        short_p.push_str("!");
        assert!(!short_p.is_shared());
        assert_eq!(short_p.as_str(), "short!");
        assert_eq!(short_c.as_str(), "short");
        assert!(!short_c.is_aliased());
    }

    #[test]
    fn as_object_accessors_still_hand_out_a_bare_field_map_3000() {
        let mut value = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
        let read: &FieldMap<OwnedValue> = value.as_object().unwrap();
        assert_eq!(read.len(), 1);
        let write: &mut FieldMap<OwnedValue> = value.as_object_mut().unwrap();
        write.insert("b".to_string(), OwnedValue::Int(2));
        assert_eq!(value.as_object().unwrap().len(), 2);
        assert!(OwnedValue::Int(1).as_object().is_none());
        assert!(OwnedValue::Int(1).as_object_mut().is_none());
    }

    /// The array handle inside a value this test built as an array, to read
    /// its sharing state.
    fn as_array_vec(value: &OwnedValue) -> &ArrayVec {
        match value {
            OwnedValue::Array(items) => items,
            other => panic!("built as an array: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- every caller built the value as an array (#2999)"
        }
    }

    /// [`ArrayVec`] exists to be invisible in the same way (#2999): one
    /// assertion per conversion/iteration impl, since each is the only thing
    /// standing between a call site and a compile error.
    #[test]
    fn array_vec_is_transparent_to_its_callers_2999() {
        // From<Vec> / Deref (read side).
        let items = ArrayVec::from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], OwnedValue::Int(1));
        assert_eq!(items.first(), Some(&OwnedValue::Int(1)));

        // make_vec (a write that changes the length), DerefMut (one that
        // keeps it) and Extend.
        let mut items = items;
        items.make_vec().push(OwnedValue::Int(3));
        items.extend([OwnedValue::Int(4)]);
        assert_eq!(items.len(), 4);
        if let Some(v) = items.get_mut(0) {
            *v = OwnedValue::Int(10);
        }

        // IntoIterator for &ArrayVec and &mut ArrayVec.
        let seen: Vec<&OwnedValue> = (&items).into_iter().collect();
        assert_eq!(seen.len(), 4);
        for v in &mut items {
            *v = OwnedValue::Int(0);
        }
        assert!(items.iter().all(|v| *v == OwnedValue::Int(0)));

        // IntoIterator for ArrayVec (owned) and FromIterator.
        let rebuilt: ArrayVec = items.clone().into_iter().collect();
        assert_eq!(rebuilt, items);

        // Equal to the bare Vec it wraps, in both directions, and round-trips
        // back out to one, both spellings.
        let plain: Vec<OwnedValue> = rebuilt.clone().into();
        assert_eq!(rebuilt, plain);
        assert_eq!(plain, rebuilt);
        assert_eq!(rebuilt.into_vec(), plain);

        // `Debug` is transparent (see `object_map_is_transparent_to_its_callers_3000`).
        let one = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        assert_eq!(
            alloc::format!("{one:?}"),
            "Array([Int(1)])",
            "ArrayVec must not appear in an OwnedValue's Debug output"
        );

        // Constructors.
        assert!(ArrayVec::new().is_empty());
        assert!(ArrayVec::default().is_empty());
        let mut sized = ArrayVec::with_capacity(8);
        assert!(sized.is_empty());
        assert!(sized.make_vec().capacity() >= 8);
    }

    /// `as_array` hands out the elements and `as_array_mut` a guard with the
    /// `Vec` methods an array write needs (#2999's public-API promise,
    /// narrowed by #6659's window to a slice on the read side, and by #7260's
    /// one-block storage to `Vec`-like methods on the write side).
    #[test]
    fn as_array_accessors_hand_out_the_elements_and_the_vec_6659() {
        let mut value = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        let read: &[OwnedValue] = value.as_array().unwrap();
        assert_eq!(read.len(), 1);
        let mut write = value.as_array_mut().unwrap();
        write.push(OwnedValue::Int(2));
        drop(write);
        assert_eq!(value.as_array().unwrap().len(), 2);
        assert!(OwnedValue::Null.as_array().is_none());
        assert!(OwnedValue::Null.as_array_mut().is_none());
    }

    /// The mechanism (#2999): a clone shares storage until one side writes,
    /// the write copies exactly once and leaves the other handle untouched,
    /// and `share_stats` names the line that copied.
    #[test]
    fn clone_shares_storage_until_the_first_write_2999() {
        use crate::jq::share_stats::{self, Kind};

        let original = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
        let (mut copy, recorded) = share_stats::measure(|| original.clone());
        assert!(recorded.is_empty(), "a clone copies nothing: {recorded:?}");
        let items = as_array_vec(&copy);
        assert!(items.is_shared());

        let ((), recorded) = share_stats::measure(|| {
            copy.as_array_mut().unwrap().push(OwnedValue::Int(3));
        });
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        let (site, n) = recorded[0];
        assert_eq!((site.kind, n), (Kind::ArrayMakeMut, 1));
        assert!(
            site.file.ends_with("value.rs"),
            "attributed to as_array_mut's caller, not to the wrapper: {site:?}"
        );
        assert_eq!(
            original.as_array().unwrap().len(),
            2,
            "the other handle is untouched"
        );
        assert_eq!(copy.as_array().unwrap().len(), 3);
        let items = as_array_vec(&copy);
        assert!(!items.is_shared(), "the write left both handles unique");

        // A second write through the now-unique handle copies nothing.
        let ((), recorded) = share_stats::measure(|| {
            copy.as_array_mut().unwrap().push(OwnedValue::Int(4));
        });
        assert!(recorded.is_empty(), "{recorded:?}");

        // Same contract for objects.
        let original = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
        let mut copy = original.clone();
        let ((), recorded) = share_stats::measure(|| {
            copy.as_object_mut()
                .unwrap()
                .insert("b".to_string(), OwnedValue::Int(2));
        });
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        assert_eq!(recorded[0].0.kind, Kind::ObjectMakeMut);
        assert_eq!(original.as_object().unwrap().len(), 1);
        assert_eq!(copy.as_object().unwrap().len(), 2);
    }

    /// Consuming a container by value moves when the handle is unique and
    /// copies when it is shared -- the by-value-destructure class the audit
    /// exists to list.
    #[test]
    fn by_value_consumption_moves_when_unique_and_copies_when_shared_2999() {
        use crate::jq::share_stats::{self, Kind};

        let unique = ArrayVec::from(vec![OwnedValue::Int(1)]);
        let (_, recorded) = share_stats::measure(|| unique.into_vec());
        assert!(recorded.is_empty(), "{recorded:?}");

        let shared = ArrayVec::from(vec![OwnedValue::Int(1)]);
        let keep = shared.clone();
        let (v, recorded) = share_stats::measure(|| shared.into_iter().collect::<Vec<_>>());
        assert_eq!(v.len(), 1);
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        assert_eq!(recorded[0].0.kind, Kind::ArrayUnwrap);
        assert_eq!(keep.len(), 1, "the surviving handle still reads");

        // The shared iterator walks from either end and the two ends meet
        // exactly once, the same contract `vec::IntoIter` gives the owned
        // arm -- `.into_iter().rev()` over an array payload compiled before
        // #2999 and must keep doing so.
        let shared = ArrayVec::from((1..=4).map(OwnedValue::Int).collect::<Vec<_>>());
        let _keep = shared.clone();
        let mut both_ends = shared.clone().into_iter();
        assert_eq!(both_ends.len(), 4);
        assert_eq!(both_ends.next(), Some(OwnedValue::Int(1)));
        assert_eq!(both_ends.next_back(), Some(OwnedValue::Int(4)));
        assert_eq!(both_ends.len(), 2);
        assert_eq!(both_ends.next_back(), Some(OwnedValue::Int(3)));
        assert_eq!(both_ends.next(), Some(OwnedValue::Int(2)));
        assert_eq!(both_ends.next(), None);
        assert_eq!(both_ends.next_back(), None);
        assert_eq!(both_ends.len(), 0);
        let reversed: Vec<OwnedValue> = shared.into_iter().rev().collect();
        assert_eq!(
            reversed,
            (1..=4).rev().map(OwnedValue::Int).collect::<Vec<_>>()
        );
        // And the owned arm, for the same `.rev()`.
        let unique = ArrayVec::from((1..=2).map(OwnedValue::Int).collect::<Vec<_>>());
        let reversed: Vec<OwnedValue> = unique.into_iter().rev().collect();
        assert_eq!(reversed, vec![OwnedValue::Int(2), OwnedValue::Int(1)]);

        let map = ObjectMap::from(IndexMap::from([("a".to_string(), OwnedValue::Int(1))]));
        let keep = map.clone();
        let (m, recorded) = share_stats::measure(|| map.into_index_map());
        assert_eq!(m.len(), 1);
        assert_eq!(recorded.len(), 1, "{recorded:?}");
        assert_eq!(recorded[0].0.kind, Kind::ObjectUnwrap);
        assert_eq!(keep.len(), 1);

        // Same both-ends contract for a shared map.
        let map = ObjectMap::from(IndexMap::from([
            ("a".to_string(), OwnedValue::Int(1)),
            ("b".to_string(), OwnedValue::Int(2)),
            ("c".to_string(), OwnedValue::Int(3)),
        ]));
        let _keep = map.clone();
        let mut both_ends = map.clone().into_iter();
        assert_eq!(both_ends.len(), 3);
        assert_eq!(both_ends.next_back().map(|(k, _)| k).as_deref(), Some("c"));
        assert_eq!(both_ends.next().map(|(k, _)| k).as_deref(), Some("a"));
        assert_eq!(both_ends.next().map(|(k, _)| k).as_deref(), Some("b"));
        assert_eq!(both_ends.len(), 0);
        assert!(both_ends.next().is_none());
        assert!(both_ends.next_back().is_none());
        let keys: Vec<String> = map.into_iter().rev().map(|(k, _)| k).collect();
        assert_eq!(keys, ["c", "b", "a"]);
        let unique = ObjectMap::from(IndexMap::from([
            ("a".to_string(), OwnedValue::Int(1)),
            ("b".to_string(), OwnedValue::Int(2)),
        ]));
        let keys: Vec<String> = unique.into_iter().rev().map(|(k, _)| k).collect();
        assert_eq!(keys, ["b", "a"]);
    }

    /// A write copies the *spine* it goes through, not the tree: writing one
    /// element's field of a shared array of objects copies the array (its
    /// element handles, not the elements) and that one object. Every other
    /// object stays one allocation shared by both documents.
    #[test]
    fn a_write_copies_only_the_spine_it_goes_through_2999() {
        use crate::jq::share_stats::{self, Kind};

        let doc = OwnedValue::array_from(
            (0..100)
                .map(|i| OwnedValue::object_from([("a".to_string(), OwnedValue::Int(i))]))
                .collect(),
        );
        let mut written = doc.clone();
        let ((), recorded) = share_stats::measure(|| {
            let mut items = written.as_array_mut().unwrap();
            let first = items[0].as_object_mut().unwrap();
            first.insert("a".to_string(), OwnedValue::Int(-1));
        });
        let kinds: Vec<_> = recorded.iter().map(|(s, n)| (s.kind, *n)).collect();
        assert_eq!(kinds, [(Kind::ArrayMakeMut, 1), (Kind::ObjectMakeMut, 1)]);
        assert_eq!(
            doc.as_array().unwrap()[0].as_object().unwrap()["a"],
            OwnedValue::Int(0)
        );
        assert_eq!(
            written.as_array().unwrap()[0].as_object().unwrap()["a"],
            OwnedValue::Int(-1)
        );
        for (a, b) in doc
            .as_array()
            .unwrap()
            .iter()
            .zip(written.as_array().unwrap().iter())
            .skip(1)
        {
            let (OwnedValue::Object(a), OwnedValue::Object(b)) = (a, b) else {
                unreachable!() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the value was built as this container a few lines above (#2999)"
            };
            assert!(a.is_shared() && b.is_shared());
            assert_eq!(a, b);
        }
    }

    /// #1171: a leading-dot number literal (with or without a `-` sign)
    /// must preserve its own source spelling as a `NumberLiteral`, not
    /// degrade to a plain lossy `Float` -- direct unit coverage of both
    /// `has_leading_dot` branches `from_number_bytes` relies on (no sign
    /// for `.5`, a `-` sign for `-.5`), complementing the CLI-level
    /// regression tests.
    #[test]
    fn test_from_number_bytes_preserves_leading_dot_spelling() {
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b".500"),
            OwnedValue::NumberLiteral(NumberRepr::Float(0.5), ".500".into())
        );
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"-.500"),
            OwnedValue::NumberLiteral(NumberRepr::Float(-0.5), "-.500".into())
        );
        // A bare `.` (no digit at all) still degrades to Null:
        // `has_leading_dot` returns `false` for it -- prefixing a `0`
        // doesn't make it strictly valid either, since there's still no
        // digit anywhere in the token.
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"."),
            OwnedValue::Null
        );
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"-."),
            OwnedValue::Null
        );
    }

    /// #2220: a trailing-dot mantissa immediately before an exponent marker
    /// must preserve its own source spelling as a `NumberLiteral` too, the
    /// same way the leading-dot case above does -- direct unit coverage of
    /// `from_number_bytes`'s third escape, complementing the CLI-level
    /// regression tests. `1.e999`'s magnitude overflows `f64`, so the
    /// stored `NumberRepr` is `Float(INFINITY)` -- the literal text is what
    /// makes the eventual jq-compat display (`1E+999`, not the `f64::MAX`
    /// stand-in) correct, not this stored numeric value.
    ///
    /// Code review: `OwnedValue`'s `PartialEq` for `NumberLiteral` compares
    /// only the parsed `NumberRepr`, not the stored `Box<str>` text (two
    /// literals that both overflow to the same infinity compare equal
    /// regardless of spelling) -- `assert_eq!` against a full
    /// `NumberLiteral(...)` value would silently pass even if this escape
    /// stored a mangled or wrong literal, defeating the point of this
    /// test. Match and assert on the literal text explicitly instead.
    #[test]
    fn test_from_number_bytes_preserves_trailing_dot_before_exponent_spelling() {
        for (bytes, expected_repr, expected_literal) in [
            (&b"1.e5"[..], NumberRepr::Float(100000.0), "1.e5"),
            (&b"-1.e5"[..], NumberRepr::Float(-100000.0), "-1.e5"),
            (&b"1.e999"[..], NumberRepr::Float(f64::INFINITY), "1.e999"),
            (
                &b"-1.e999"[..],
                NumberRepr::Float(f64::NEG_INFINITY),
                "-1.e999",
            ),
            // Composes with the leading-zero escape above: a token can
            // have both a redundant leading zero *and* a trailing dot
            // before its exponent at once (`007.e999`) -- neither escape
            // alone fixes it, since each only resolves its own half.
            (
                &b"007.e999"[..],
                NumberRepr::Float(f64::INFINITY),
                "007.e999",
            ),
            (
                &b"-007.e999"[..],
                NumberRepr::Float(f64::NEG_INFINITY),
                "-007.e999",
            ),
        ] {
            match OwnedValue::from_number_bytes::<JqSemantics>(bytes) {
                OwnedValue::NumberLiteral(repr, literal) => {
                    assert_eq!(repr, expected_repr, "input {bytes:?}");
                    assert_eq!(&*literal, expected_literal, "input {bytes:?}");
                }
                other => panic!("input {bytes:?}: expected NumberLiteral, got {other:?}"),
            }
        }
        // A trailing dot with *no* exponent (`1.`) is untouched by this
        // escape -- real jq doesn't preserve that spelling either (`[1.]`
        // -> `[1]`), so it still degrades to a plain `Float` via the
        // pre-existing fallback below, not a `NumberLiteral`.
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"1."),
            OwnedValue::Float(1.0)
        );
        // Genuinely malformed shapes (two dots) stay untouched by this
        // escape too: the inserted `0` can't make `1.5.3` valid either way.
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"1.5.3"),
            OwnedValue::Null
        );
    }

    #[test]
    fn test_constructors() {
        assert_eq!(OwnedValue::null(), OwnedValue::Null);
        assert_eq!(OwnedValue::bool(true), OwnedValue::Bool(true));
        assert_eq!(OwnedValue::int(42), OwnedValue::Int(42));
        assert_eq!(OwnedValue::float(2.5), OwnedValue::Float(2.5));
        assert_eq!(
            OwnedValue::string("hello"),
            OwnedValue::String("hello".into())
        );
    }

    #[test]
    fn test_truthy() {
        assert!(!OwnedValue::Null.is_truthy());
        assert!(!OwnedValue::Bool(false).is_truthy());
        assert!(OwnedValue::Bool(true).is_truthy());
        assert!(OwnedValue::Int(0).is_truthy()); // 0 is truthy in jq!
        assert!(OwnedValue::String(String::new().into()).is_truthy()); // "" is truthy in jq!
        assert!(OwnedValue::array().is_truthy()); // [] is truthy in jq!
    }

    #[test]
    fn test_type_name() {
        assert_eq!(OwnedValue::Null.type_name(), "null");
        assert_eq!(OwnedValue::Bool(true).type_name(), "boolean");
        assert_eq!(OwnedValue::Int(42).type_name(), "number");
        assert_eq!(OwnedValue::Float(2.5).type_name(), "number");
        assert_eq!(
            OwnedValue::String(String::new().into()).type_name(),
            "string"
        );
        assert_eq!(OwnedValue::array().type_name(), "array");
        assert_eq!(
            OwnedValue::Object(IndexMap::new().into()).type_name(),
            "object"
        );
    }

    #[test]
    fn test_length() {
        assert_eq!(OwnedValue::Null.length(), Some(0));
        assert_eq!(OwnedValue::String("hello".into()).length(), Some(5));
        assert_eq!(OwnedValue::String("héllo".into()).length(), Some(5)); // Unicode
        assert_eq!(
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]).length(),
            Some(2)
        );
        assert_eq!(OwnedValue::Bool(true).length(), None);
        assert_eq!(OwnedValue::Int(42).length(), None);
    }

    #[test]
    fn test_to_json() {
        assert_eq!(OwnedValue::Null.to_json(), "null");
        assert_eq!(OwnedValue::Bool(true).to_json(), "true");
        assert_eq!(OwnedValue::Bool(false).to_json(), "false");
        assert_eq!(OwnedValue::Int(42).to_json(), "42");
        assert_eq!(OwnedValue::Float(2.5).to_json(), "2.5");
        assert_eq!(OwnedValue::String("hello".into()).to_json(), "\"hello\"");
        assert_eq!(
            OwnedValue::String("hello\nworld".into()).to_json(),
            "\"hello\\nworld\""
        );
        assert_eq!(
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]).to_json(),
            "[1,2]"
        );
    }

    /// `to_json` is what `tojson`, `@json`, `tostring` and string interpolation
    /// all render through, so its escaping has to be jq's. Pinned against
    /// jq-1.7.1 (#385):
    ///
    /// ```console
    /// $ printf '"a\\u0001b\\u007fc\\u0085d\\u0008e\\u000cf"' | jq -r tojson | od -An -c
    ///     "   a   \   u   0   0   0   1   b   \   u   0   0   7   f   c
    ///   302 205   d   \   b   e   \   f   f   "  \n
    /// ```
    #[test]
    fn test_to_json_string_escaping_matches_jq() {
        let json = |s: &str| OwnedValue::String(s.into()).to_json();

        // Backspace and form feed take jq's short forms, not the long
        // \u0008/\u000c that yq uses.
        assert_eq!(json("\u{8}\u{c}"), "\"\\b\\f\"");
        // Other C0 controls, and DEL, take the long form.
        assert_eq!(json("\u{1}\u{1f}"), "\"\\u0001\\u001f\"");
        assert_eq!(json("\u{7f}"), "\"\\u007f\"");
        // C1 controls are emitted raw: `char::is_control()` covers them but
        // JSON does not require escaping them and jq does not escape them.
        assert_eq!(json("a\u{85}b"), "\"a\u{85}b\"");
        assert_eq!(json("\u{80}\u{9f}"), "\"\u{80}\u{9f}\"");
        // Non-ASCII is untouched, above and below the BMP.
        assert_eq!(json("café 😀"), "\"café 😀\"");
        // Object keys take the same treatment as values.
        let mut obj = IndexMap::new();
        obj.insert("k\u{85}\u{8}".to_string(), OwnedValue::Int(1));
        assert_eq!(
            OwnedValue::Object(obj.into()).to_json(),
            "{\"k\u{85}\\b\":1}"
        );
    }

    /// Whatever `to_json` emits has to parse back to the value it came from —
    /// the escaping change must not make a control character round-trip badly.
    #[test]
    fn test_to_json_round_trips_through_a_parser() {
        for cp in (0u32..=0xFF).chain([0x2028, 0x1F600]) {
            let c = char::from_u32(cp).unwrap();
            let value = OwnedValue::String(SharableString::from(c));
            let json = value.to_json();
            let parsed: serde_json::Value =
                serde_json::from_str(&json).unwrap_or_else(|e| panic!("U+{cp:04X}: {json:?}: {e}"));
            assert_eq!(
                parsed.as_str(),
                Some(String::from(c).as_str()),
                "U+{cp:04X}"
            );
        }
    }

    #[test]
    fn test_from_literal() {
        assert_eq!(OwnedValue::from(Literal::Null), OwnedValue::Null);
        assert_eq!(
            OwnedValue::from(Literal::Bool(true)),
            OwnedValue::Bool(true)
        );
        assert_eq!(OwnedValue::from(Literal::Int(42)), OwnedValue::Int(42));
        assert_eq!(
            OwnedValue::from(Literal::Float(2.5)),
            OwnedValue::Float(2.5)
        );
        assert_eq!(
            OwnedValue::from(Literal::String("hello".into())),
            OwnedValue::String("hello".into())
        );
        // #1035: a filter-literal number keeps its own source spelling
        // through this conversion too, same as `literal_to_owned`'s
        // sibling in eval.rs.
        match OwnedValue::from(Literal::number_literal("1.500".to_string())) {
            OwnedValue::NumberLiteral(NumberRepr::Float(f), text) => {
                assert_eq!(f, 1.5);
                assert_eq!(text.as_ref(), "1.500");
            }
            other => panic!("expected NumberLiteral, got {other:?}"),
        }
        // Borrowed `From<&Literal>` agrees with owned `From<Literal>` across every variant.
        for lit in [
            Literal::Null,
            Literal::Bool(false),
            Literal::Int(-7),
            Literal::Float(3.5),
            Literal::String("borrowed".into()),
            Literal::number_literal("42".to_string()),
            Literal::number_literal("12345678901234567890".to_string()),
        ] {
            assert_eq!(OwnedValue::from(&lit), OwnedValue::from(lit));
        }
    }

    #[test]
    fn test_collection_constructors() {
        assert_eq!(OwnedValue::array(), OwnedValue::array());
        assert_eq!(
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
        );
        assert_eq!(
            OwnedValue::object(),
            OwnedValue::Object(IndexMap::new().into())
        );
        let obj = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
        assert_eq!(obj.as_object().unwrap().get("a"), Some(&OwnedValue::Int(1)));
    }

    #[test]
    fn test_is_null() {
        assert!(OwnedValue::Null.is_null());
        assert!(!OwnedValue::Bool(false).is_null());
        assert!(!OwnedValue::Int(0).is_null());
    }

    #[test]
    fn test_is_number() {
        assert!(OwnedValue::Int(1).is_number());
        assert!(OwnedValue::Float(1.5).is_number());
        assert!(OwnedValue::NumberLiteral(NumberRepr::Int(1), "1".into()).is_number());
        assert!(!OwnedValue::String("1".into()).is_number());
        assert!(!OwnedValue::Bool(true).is_number());
        assert!(!OwnedValue::Null.is_number());
        assert!(!OwnedValue::array().is_number());
    }

    #[test]
    fn test_as_bool() {
        assert_eq!(OwnedValue::Bool(true).as_bool(), Some(true));
        assert_eq!(OwnedValue::Bool(false).as_bool(), Some(false));
        assert_eq!(OwnedValue::Int(1).as_bool(), None);
        assert_eq!(OwnedValue::Null.as_bool(), None);
    }

    #[test]
    fn test_as_i64() {
        assert_eq!(OwnedValue::Int(42).as_i64(), Some(42));
        // A float with an integral value converts to i64...
        assert_eq!(OwnedValue::Float(3.0).as_i64(), Some(3));
        // ...but a fractional float does not.
        assert_eq!(OwnedValue::Float(3.5).as_i64(), None);
        assert_eq!(OwnedValue::String("3".into()).as_i64(), None);
    }

    #[test]
    fn test_as_f64() {
        assert_eq!(OwnedValue::Int(42).as_f64(), Some(42.0));
        assert_eq!(OwnedValue::Float(2.5).as_f64(), Some(2.5));
        assert_eq!(OwnedValue::Bool(true).as_f64(), None);
    }

    #[test]
    fn test_as_str() {
        assert_eq!(OwnedValue::String("hi".into()).as_str(), Some("hi"));
        assert_eq!(OwnedValue::Int(1).as_str(), None);
    }

    #[test]
    fn test_as_array_and_mut() {
        let mut v = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        assert_eq!(v.as_array(), Some(&[OwnedValue::Int(1)][..]));
        v.as_array_mut().unwrap().push(OwnedValue::Int(2));
        assert_eq!(
            v,
            OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
        );
        assert_eq!(OwnedValue::Null.as_array(), None);
        assert!(OwnedValue::Null.as_array_mut().is_none());
    }

    #[test]
    fn test_as_object_and_mut() {
        let mut map = IndexMap::new();
        map.insert("a".to_string(), OwnedValue::Int(1));
        let mut v = OwnedValue::Object(map.into());
        assert_eq!(v.as_object().unwrap().len(), 1);
        v.as_object_mut()
            .unwrap()
            .insert("b".to_string(), OwnedValue::Int(2));
        assert_eq!(v.as_object().unwrap().len(), 2);
        assert_eq!(OwnedValue::Int(1).as_object(), None);
        assert_eq!(OwnedValue::Int(1).as_object_mut(), None);
    }

    #[test]
    fn test_from_primitives() {
        assert_eq!(OwnedValue::from(true), OwnedValue::Bool(true));
        assert_eq!(OwnedValue::from(7i64), OwnedValue::Int(7));
        assert_eq!(OwnedValue::from(1.5f64), OwnedValue::Float(1.5));
        assert_eq!(
            OwnedValue::from(String::from("s")),
            OwnedValue::String("s".into())
        );
        assert_eq!(OwnedValue::from("s"), OwnedValue::String("s".into()));
    }

    #[test]
    fn test_eq_is_numeric_across_int_and_float() {
        // The whole point of the hand-written `PartialEq`: `1 == 1.0` (#156).
        assert_eq!(OwnedValue::Int(1), OwnedValue::Float(1.0));
        assert_eq!(OwnedValue::Float(1.0), OwnedValue::Int(1));
        assert_eq!(OwnedValue::Int(-7), OwnedValue::Float(-7.0));
        assert_ne!(OwnedValue::Int(1), OwnedValue::Float(1.5));
        assert_ne!(OwnedValue::Float(1.5), OwnedValue::Int(1));
        // Same-representation comparisons are unchanged.
        assert_eq!(OwnedValue::Int(2), OwnedValue::Int(2));
        assert_ne!(OwnedValue::Int(2), OwnedValue::Int(3));
        assert_eq!(OwnedValue::Float(2.5), OwnedValue::Float(2.5));
    }

    #[test]
    fn test_eq_int_int_keeps_i64_precision() {
        // Widening both sides to f64 would collapse these two; jq 1.7 keeps
        // integer literal precision here and so do we.
        assert_ne!(
            OwnedValue::Int(9_007_199_254_740_993),
            OwnedValue::Int(9_007_199_254_740_992)
        );
    }

    #[test]
    fn test_eq_nan_is_never_equal() {
        // Matches jq: `nan == nan` is false. This is why equality cannot be
        // expressed as `compare_values(..) == Equal` -- `compare_values` orders
        // NaN as strictly `Less` than every number, including another NaN
        // (#421), not `Equal`.
        let nan = OwnedValue::Float(f64::NAN);
        assert_ne!(nan, nan.clone());
        assert_ne!(nan, OwnedValue::Int(0));
        // Infinities, by contrast, do compare equal to themselves.
        assert_eq!(
            OwnedValue::Float(f64::INFINITY),
            OwnedValue::Float(f64::INFINITY)
        );
        assert_ne!(
            OwnedValue::Float(f64::INFINITY),
            OwnedValue::Float(f64::NEG_INFINITY)
        );
    }

    #[test]
    fn test_eq_signed_zero() {
        // jq: `-0.0 == 0` and `-0.0 == 0.0` are both true.
        assert_eq!(OwnedValue::Float(-0.0), OwnedValue::Int(0));
        assert_eq!(OwnedValue::Float(-0.0), OwnedValue::Float(0.0));
    }

    #[test]
    fn test_eq_recurses_through_containers() {
        // `Vec`/`IndexMap` inherit element equality, so containers are numeric-aware too.
        assert_eq!(
            OwnedValue::array_from(vec![OwnedValue::Int(1)]),
            OwnedValue::array_from(vec![OwnedValue::Float(1.0)])
        );
        assert_ne!(
            OwnedValue::array_from(vec![OwnedValue::Int(1)]),
            OwnedValue::array_from(vec![OwnedValue::Float(1.0), OwnedValue::Int(2)])
        );
        assert_eq!(
            OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]),
            OwnedValue::object_from([("a".to_string(), OwnedValue::Float(1.0))])
        );
        // Objects compare order-insensitively, as in jq.
        assert_eq!(
            OwnedValue::object_from([
                ("a".to_string(), OwnedValue::Int(1)),
                ("b".to_string(), OwnedValue::Int(2)),
            ]),
            OwnedValue::object_from([
                ("b".to_string(), OwnedValue::Float(2.0)),
                ("a".to_string(), OwnedValue::Int(1)),
            ])
        );
    }

    #[test]
    fn test_eq_across_types_is_false() {
        // Numbers are only conflated with each other -- never with other types.
        assert_ne!(OwnedValue::Int(1), OwnedValue::String("1".into()));
        assert_ne!(OwnedValue::Int(1), OwnedValue::Bool(true));
        assert_ne!(OwnedValue::Int(0), OwnedValue::Bool(false));
        assert_ne!(OwnedValue::Int(0), OwnedValue::Null);
        assert_ne!(OwnedValue::Float(0.0), OwnedValue::Null);
        assert_ne!(
            OwnedValue::array(),
            OwnedValue::Object(IndexMap::new().into())
        );
    }

    #[test]
    fn test_from_vec() {
        let v: OwnedValue = vec![1i64, 2, 3].into();
        assert_eq!(
            v,
            OwnedValue::Array(
                vec![OwnedValue::Int(1), OwnedValue::Int(2), OwnedValue::Int(3)].into()
            )
        );
    }

    // =========================================================================
    // NumberLiteral (#387: tostring/tojson lose a number's source literal)
    // =========================================================================

    #[test]
    fn test_from_number_literal_picks_int_or_float() {
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("42"),
            OwnedValue::NumberLiteral(NumberRepr::Int(42), "42".into())
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1.0"),
            OwnedValue::NumberLiteral(NumberRepr::Float(1.0), "1.0".into())
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1e100"),
            OwnedValue::NumberLiteral(NumberRepr::Float(1e100), "1e100".into())
        );
    }

    #[test]
    fn test_number_literal_eq_matches_plain_int_and_float() {
        // A NumberLiteral is numerically equal to the plain variant it parses
        // to, and to the other representation of the same number -- equality
        // never looks at the source text (#387).
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("42"),
            OwnedValue::Int(42)
        );
        assert_eq!(
            OwnedValue::Int(42),
            OwnedValue::from_number_literal::<JqSemantics>("42")
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1.0"),
            OwnedValue::Float(1.0)
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1.0"),
            OwnedValue::Int(1)
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1e0"),
            OwnedValue::from_number_literal::<JqSemantics>("1")
        );
        assert_ne!(
            OwnedValue::from_number_literal::<JqSemantics>("1.5"),
            OwnedValue::Int(1)
        );
    }

    #[test]
    fn test_number_repr_agrees_with_partial_eq_across_variants() {
        // `number_repr` must return the same `NumberRepr` regardless of which
        // of the three numeric variants a value happens to be in, and
        // `numeric_repr_cmp` must call two values `Equal` exactly when
        // `numeric_repr_eq` calls them equal -- otherwise ordering-based
        // consumers (`sort`, `group_by`, `unique`) can disagree with `==`
        // about the very same pair (#387: this actually happened for a
        // `NumberLiteral` operand above 2^53, before `compare_values` was
        // rewritten to share this exact dispatch with equality).
        let pairs = [
            (
                OwnedValue::Int(42),
                OwnedValue::from_number_literal::<JqSemantics>("42"),
            ),
            (
                OwnedValue::Float(1.5),
                OwnedValue::from_number_literal::<JqSemantics>("1.5"),
            ),
            (
                OwnedValue::from_number_literal::<JqSemantics>("1.0"),
                OwnedValue::from_number_literal::<JqSemantics>("1e0"),
            ),
            // The precision-boundary case #387 regressed: a `NumberLiteral`
            // `Int` above 2^53 against a `Float` that collapses to the same
            // `f64` value on widening.
            (
                OwnedValue::from_number_literal::<JqSemantics>("9007199254740993"),
                OwnedValue::Float(9007199254740992.0),
            ),
            // An 18-digit `Int` literal against the double jq's own literal
            // rounding produces for it: *unequal* under the mode-blind plain
            // widening (`PartialEq`, `numeric_repr_cmp`), which is the pair
            // both must agree on; jq-mode `==` answers separately through
            // `jq_numeric_cmp` (#2906, tested below).
            (
                OwnedValue::from_number_literal::<JqSemantics>("869389897822472004"),
                OwnedValue::Float(869389897822471936.0),
            ),
        ];
        for (a, b) in pairs {
            let are_eq = a == b;
            let ra = a.number_repr().expect("numeric operand");
            let rb = b.number_repr().expect("numeric operand");
            assert_eq!(
                numeric_repr_eq(ra, rb),
                are_eq,
                "numeric_repr_eq disagrees with OwnedValue::eq for {a:?} vs {b:?}"
            );
            assert_eq!(
                numeric_repr_cmp(ra, rb) == core::cmp::Ordering::Equal,
                are_eq,
                "numeric_repr_cmp disagrees with OwnedValue::eq for {a:?} vs {b:?}"
            );
        }
    }

    /// #2906: `cmp_decimal_literals` is jq's `decNumberCompare` on two
    /// literal spellings -- exact, so doubles never enter into it.
    #[test]
    fn test_cmp_decimal_literals_is_exact_2906() {
        use core::cmp::Ordering::{Equal, Greater, Less};
        for (a, b, want) in [
            ("869389897822472004", "869389897822472004.0", Equal),
            ("869389897822472004", "869389897822471936.5", Greater),
            ("869389897822472004", "869389897822472000.5", Greater),
            ("869389897822472004", "869389897822472004.5", Less),
            ("9007199254740993", "9007199254740992.0", Greater),
            ("1.00000000000000001", "1.0", Greater),
            ("1.0", "1", Equal),
            ("1.50", "1.5", Equal),
            ("1e2", "100", Equal),
            ("1E+2", "99.999999999999999999", Greater),
            ("0.1", "1e-1", Equal),
            (".5", "0.5", Equal),
            ("-.5", "-0.5", Equal),
            ("-0", "0", Equal),
            ("0.0", "-0.0e5", Equal),
            ("-1", "1", Less),
            ("-2", "-10", Greater),
            ("-2.5", "-2.25", Less),
            ("12", "123", Less),
            ("123", "12", Greater),
            ("1e999", "1e1000", Less),
            ("1e-400", "0", Greater),
            ("-1e-400", "0", Less),
            // #7924: past `Emax` both are decNumber's infinity, so equal (jq 1.7.1 and 1.8.2).
            ("1e999999999999999999999", "2e999999999999999999999", Equal),
            // Exponents too long for `i128` saturate; the fraction and
            // digit-count adjustments must not overflow around them.
            (
                "1.5e999999999999999999999999999999999999999999999",
                "2e999999999999999999999999999999999999999999999",
                Equal,
            ),
            // #7924: past `Etiny` both round to zero.
            (
                "1.5e-999999999999999999999999999999999999999999999",
                "0",
                Equal,
            ),
            (
                "-0.25e-999999999999999999999999999999999999999999999",
                "0",
                Equal,
            ),
        ] {
            assert_eq!(cmp_decimal_literals(a, b), want, "{a} vs {b}");
            assert_eq!(cmp_decimal_literals(b, a), want.reverse(), "{b} vs {a}");
        }
    }

    /// #7924: `cmp_decimal_literals` compares each literal as jq's decNumber holds it once parsed:
    /// rounded half-up to `Etiny` (-1147483646) below, an infinity past `Emax` (999999999) above.
    /// Every pair was captured from jq 1.7.1 (`/usr/bin/jq -nc '[A == B, A < B]'`), and jq 1.8.2
    /// agrees.
    #[test]
    fn test_cmp_decimal_literals_rounds_as_decnumber_parses_7924() {
        use core::cmp::Ordering::{Equal, Greater, Less};
        for (a, b, want) in [
            ("1e-1999999999", "0", Equal),
            ("-1e-1999999999", "0", Equal),
            ("1e-1147483647", "0", Equal),
            ("4.99e-1147483647", "0", Equal),
            ("1e-1147483646", "0", Greater),
            ("12e-1147483647", "1e-1147483646", Equal),
            ("15e-1147483647", "2e-1147483646", Equal),
            ("25e-1147483647", "3e-1147483646", Equal),
            ("5e-1147483647", "1e-1147483646", Equal),
            ("-5e-1147483647", "-1e-1147483646", Equal),
            ("99.5e-1147483647", "1e-1147483645", Equal),
            ("9.95e-1147483646", "1e-1147483645", Equal),
            ("1.5e-1147483646", "2e-1147483646", Equal),
            ("123456789e-1147483650", "12346e-1147483646", Equal),
            ("1234567895e-1147483655", "12346e-1147483650", Equal),
            // Rounded down to `100E-1147483646`, whose trailing zeros fold into the exponent.
            ("1001e-1147483647", "1e-1147483644", Equal),
            ("1001e-1147483647", "1.01e-1147483644", Less),
            ("1e-400", "1e-1999999999", Greater),
            ("1e999999999", "1e1000000000", Less),
            ("9.99e999999999", "1e1000000000", Less),
            ("10e999999999", "1e1000000000", Equal),
            ("1e1000000000", "2e1000000000", Equal),
            ("1e1999999999", "1e1000000000", Equal),
            ("-1e1000000000", "-2e1000000000", Equal),
            ("-1e1000000000", "1e1000000000", Less),
            ("0.1e1000000000", "1e999999999", Equal),
        ] {
            assert_eq!(cmp_decimal_literals(a, b), want, "{a} vs {b}");
            assert_eq!(cmp_decimal_literals(b, a), want.reverse(), "{b} vs {a}");
        }
        // A document's spelled infinity (#7469) is the infinity a literal past `Emax` becomes.
        for (a, b, want) in [
            ("Infinity", "1e1000000000", Equal),
            ("-Infinity", "-2e1000000000", Equal),
            ("Infinity", "1e999999999", Greater),
            ("-infinity", "-1e999999999", Less),
        ] {
            assert_eq!(cmp_literal_texts(a, b), want, "{a} vs {b}");
            assert_eq!(cmp_literal_texts(b, a), want.reverse(), "{b} vs {a}");
        }
        for zero in ["1e-1999999999", "4.99e-1147483647", "0e5", "0.0"] {
            assert!(literal_rounds_to_zero(zero), "{zero}");
        }
        for nonzero in [
            "5e-1147483647",
            "1e-1147483646",
            "1e-400",
            "1e1000000000",
            "Infinity",
            "infinity",
        ] {
            assert!(!literal_rounds_to_zero(nonzero), "{nonzero}");
        }
    }

    /// #2906: jq-mode number comparison -- two literals exactly, a literal
    /// against a computed double through the 17-digit rounding. Every
    /// expectation was captured live against `/usr/bin/jq` 1.7.1.
    #[test]
    fn test_jq_numeric_cmp_literal_pairs_exact_and_computed_pairs_rounded_2906() {
        use core::cmp::Ordering::{Equal, Greater, Less};
        let lit = OwnedValue::from_number_literal::<JqSemantics>;
        let computed = |f: f64| OwnedValue::Float(f);
        // `869389897822472004 + 0` in jq: the literal rounds to ...000, whose
        // nearest double is ...1936.
        let sum = computed(869389897822471936.0);
        for (a, b, want) in [
            // literal vs computed: widen through the literal rounding
            (lit("869389897822472004"), sum.clone(), Equal),
            (OwnedValue::Int(869389897822472004), sum.clone(), Equal),
            (OwnedValue::Int(3), sum.clone(), Less),
            (lit("869389897822472000"), sum.clone(), Equal),
            (lit("869389897822472100"), sum.clone(), Greater),
            (lit("869389897822471936.0"), sum.clone(), Equal),
            // literal vs literal: exact decimals, no rounding on either side
            (
                lit("869389897822472004"),
                lit("869389897822471936.0"),
                Greater,
            ),
            (
                lit("869389897822472004"),
                lit("869389897822472004.0"),
                Equal,
            ),
            (
                lit("869389897822472004"),
                lit("869389897822471936.5"),
                Greater,
            ),
            (
                lit("869389897822472004"),
                lit("869389897822472000.5"),
                Greater,
            ),
            (lit("869389897822472004"), lit("869389897822472064.0"), Less),
            // A bare `Int` is computed (#6275): a double against the
            // literal's digits-rounded double, never the exact digits.
            (OwnedValue::Int(2), lit("2.00000000000000000001"), Equal),
            (OwnedValue::Int(2), lit("2.0000000000000004"), Less),
            (lit("2.00000000000000000001"), OwnedValue::Int(2), Equal),
            (OwnedValue::Int(0), lit("1e-400"), Equal),
            (OwnedValue::Int(3), OwnedValue::Float(3.0), Equal),
            (
                OwnedValue::Int(9007199254740992),
                lit("9007199254740993"),
                Equal,
            ),
            (
                OwnedValue::Int(9007199254740992),
                lit("9007199254740994"),
                Less,
            ),
            (
                lit("9007199254740993"),
                OwnedValue::Int(9007199254740992),
                Equal,
            ),
            (
                OwnedValue::Int(-9007199254740992),
                lit("-9007199254740993"),
                Equal,
            ),
            // Two bare `Int`s past 2^53 stay exact (the `range` walk's values,
            // ordered by `compare_values` as `i64` too), and so does a
            // literal pair.
            (
                OwnedValue::Int(9007199254740992),
                OwnedValue::Int(9007199254740993),
                Less,
            ),
            (
                OwnedValue::Int(9007199254740992),
                OwnedValue::Int(9007199254740994),
                Less,
            ),
            (lit("9007199254740993"), lit("9007199254740992"), Greater),
            (
                lit("9007199254740993"),
                OwnedValue::Int(9007199254740994),
                Less,
            ),
            (lit("9007199254740993"), lit("9007199254740992.0"), Greater),
            (lit("1.00000000000000001"), lit("1.0"), Greater),
            (lit("1.50"), lit("1.5"), Equal),
            (lit("1e999"), lit("1e1000"), Less),
            (OwnedValue::Int(3), lit("3.0"), Equal),
            (OwnedValue::Int(3), OwnedValue::Int(4), Less),
            // computed vs computed, and the NaN rule
            (computed(1.5), computed(1.5), Equal),
            (computed(f64::NAN), computed(f64::NAN), Less),
            (lit("1"), computed(f64::NAN), Greater),
            (computed(-0.0), lit("0"), Equal),
        ] {
            assert_eq!(jq_numeric_cmp(&a, &b), Some(want), "{a:?} vs {b:?}");
            assert_eq!(
                owned_value_eq::<JqSemantics>(&a, &b),
                want == Equal,
                "jq-mode == disagrees with jq_numeric_cmp for {a:?} vs {b:?}"
            );
        }
        assert_eq!(jq_numeric_cmp(&OwnedValue::Null, &OwnedValue::Int(1)), None);
        assert_eq!(
            jq_numeric_cmp(&lit("1"), &OwnedValue::String("1".into())),
            None
        );
    }

    /// #2906: jq converts an integer literal to a double by first rounding
    /// its decimal digits to 17 significant digits (half-even), then
    /// rounding that to the nearest double. Every expectation here is the
    /// double real jq 1.7.1 prints for `<literal> + 0`, compared bit-exact.
    #[test]
    fn test_jq_literal_int_to_f64_rounds_to_17_decimal_digits_2906() {
        let cases: [(i64, f64); 16] = [
            // Below 10^17 the 17-digit rounding is the identity.
            (0, 0.0),
            (9007199254740993, 9007199254740992.0),
            (10000000000000005, 10000000000000004.0),
            (99999999999999999, 100000000000000000.0),
            // 10^17 itself and a tie that rounds to the even kept digit.
            (100000000000000000, 100000000000000000.0),
            (100000000000000005, 100000000000000000.0),
            (100000000000000015, 100000000000000020.0),
            // The issue's own operand: 18 digits, rounds to ...000, whose
            // nearest double is ...1936 (tie to even), not the exact
            // integer's nearest double ...2064.
            (869389897822472004, 869389897822471936.0),
            // Ties on an odd/even kept digit.
            (123456789012345675, 123456789012345680.0),
            (123456789012345665, 123456789012345660.0),
            (123456789012345685, 123456789012345680.0),
            // Carry across every digit: 18 digits become 10^18.
            (999999999999999995, 1000000000000000000.0),
            // 19 digits round in units of 100.
            (1234567890123456750, 1234567890123456800.0),
            (1234567890123456650, 1234567890123456600.0),
            (i64::MAX, 9223372036854775808.0),
            (i64::MIN, -9223372036854775808.0),
        ];
        for (n, want) in cases {
            let got = jq_literal_int_to_f64(n);
            assert_eq!(
                got.to_bits(),
                want.to_bits(),
                "jq_literal_int_to_f64({n}) = {got}, want {want}"
            );
            // `0` negates to `-0.0` (a different bit pattern) and `i64::MIN`
            // has no negation, so those two only check the positive side.
            if let Some(negated) = n.checked_neg().filter(|_| n != 0) {
                assert_eq!(
                    jq_literal_int_to_f64(negated).to_bits(),
                    (-want).to_bits(),
                    "jq_literal_int_to_f64 is not sign-symmetric at {n}"
                );
            }
        }
    }

    /// Round the decimal spelling of `n` to 17 significant digits and parse
    /// the result -- an independent, string-based route to the same double
    /// [`jq_literal_int_to_f64`] computes with integer arithmetic, mirroring
    /// jq's own `decNumberToString` + `strtod` shape. `core`'s `{:.16e}`
    /// formatter rounds an integer's coefficient half-even, exactly the
    /// decNumber rule.
    fn round_decimal_string_to_17_digits(n: i64) -> f64 {
        let sign = if n < 0 { "-" } else { "" };
        format!("{sign}{:.16e}", n.unsigned_abs())
            .parse::<f64>()
            .unwrap()
    }

    /// #2936: [`jq_literal_text_to_f64`] against `/usr/bin/jq` 1.7.1 on
    /// 2,015 literals -- `tests/data/jq-literal-17-digit-oracle-2936.tsv`,
    /// captured as `[.[] | . + 0 | tojson]` over the whole table in one call.
    /// The rows are seeded random fractions of 18-30 digits, 19-digit
    /// integers past `i64`, 20-30-digit integers, mantissa+exponent forms
    /// over `e-320..e300`, a near-tie generator whose 18th-digit tails are
    /// `5`, `50`, `500001`, `49999`, `5000000000000001`, `51`, `45`, `55`
    /// (uniform digits almost never produce a tie, so the alphabet is part
    /// of the claim), and the lenient spellings (`.27…`, `007.29…`, `-2.7…`,
    /// `9.99999999999999999e5`'s carry, the subnormal tie, the overflow
    /// boundary, `e400`/`e-390`). jq prints a double with 17 significant
    /// digits, so parsing its text back gives the exact double it held
    /// (an infinity is written `inf`/`-inf`, since jq prints one as the
    /// `DBL_MAX` text).
    ///
    /// The plain parse is the known-bad build: it must disagree with jq on
    /// some rows (it does on 2-6% of random ones), or the table proves
    /// nothing.
    #[test]
    fn test_jq_literal_text_to_f64_matches_jq_oracle_table_2936() {
        let table = include_str!("../../tests/data/jq-literal-17-digit-oracle-2936.tsv");
        let mut rows = 0;
        let mut plain_disagrees = 0;
        for line in table.lines() {
            let Some((literal, jq_text)) = line.split_once('\t') else {
                panic!("malformed oracle row: {line:?}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the failure message for a malformed oracle table (#2936)"
            };
            rows += 1;
            // jq prints an infinite double as the `DBL_MAX` text, so the
            // capture asked `isinfinite` and wrote `inf`/`-inf` for those
            // rows rather than a text that would parse as finite.
            let expected: f64 = match jq_text {
                "inf" => f64::INFINITY,
                "-inf" => f64::NEG_INFINITY,
                _ => jq_text
                    .parse()
                    .unwrap_or_else(|_| panic!("jq's own output must parse: {jq_text:?}")),
            };
            let got = jq_literal_text_to_f64(literal)
                .unwrap_or_else(|| panic!("{literal:?} must be a number"));
            assert_eq!(
                got.to_bits(),
                expected.to_bits(),
                "{literal}: jq {jq_text}, got {got:e}"
            );
            let plain: f64 = literal.parse().unwrap();
            if plain.to_bits() != expected.to_bits() {
                plain_disagrees += 1;
            }
            // Sign symmetry: the negated text is the negated double.
            if !literal.starts_with('-') {
                let negated = format!("-{literal}");
                assert_eq!(
                    jq_literal_text_to_f64(&negated).map(f64::to_bits),
                    Some((-got).to_bits()),
                    "{negated}"
                );
            }
            // The mode split: jq's parse is this helper, yq's is the plain
            // one. No row fits an `i64` (every integer row is past its
            // range), so the jq-mode repr is always the `Float` arm here.
            assert!(
                literal.parse::<i64>().is_err(),
                "table row fits i64: {literal}"
            );
            assert_eq!(
                parse_i64_or_f64_in::<JqSemantics>(literal),
                Some(NumberRepr::Float(got)),
                "{literal}"
            );
            assert_eq!(
                parse_i64_or_f64_in::<YqSemantics>(literal),
                parse_i64_or_f64(literal),
                "{literal}"
            );
        }
        assert!(rows > 2000, "oracle table too small: {rows}");
        assert!(
            plain_disagrees > 40,
            "the table must separate the plain parse from jq's ({plain_disagrees} rows do)"
        );
    }

    /// #2936: the hand-checked rows, each captured from jq 1.7.1, and the
    /// fast path's identity on every literal of at most 17 significant
    /// digits.
    #[test]
    fn test_jq_literal_text_to_f64_rows_2936() {
        for (literal, expected) in [
            ("2.7293109604053567083", 2.7293109604053565),
            ("869389897822472004.9", 869389897822471936.0),
            ("99999999999999999999", 1e20),
            ("9.99999999999999999e5", 1000000.0),
            ("9.999999999999999950e22", 1e23),
            ("2.4703282292062327209e-324", 0.0),
            ("1.797693134862315808e308", f64::MAX),
            ("1.00000000000000000001e400", f64::INFINITY),
            ("1.00000000000000000001e-390", 0.0),
            (
                "0.00000000000000000000000000001234567890123456789",
                1.2345678901234569e-29,
            ),
            (".27293109604053567083", 0.27293109604053567),
            ("007.29310960405356708", 7.2931096040535675),
            ("1.e5", 1e5),
            ("-.5", -0.5),
            ("0", 0.0),
            ("-0", -0.0),
            ("0.000", 0.0),
            ("1e400", f64::INFINITY),
        ] {
            let got = jq_literal_text_to_f64(literal).unwrap();
            assert_eq!(got.to_bits(), expected.to_bits(), "{literal}: got {got:e}");
        }
        for short in [
            "0",
            "1",
            "-1",
            "1.5",
            "1.500",
            "12345678901234567",
            "1.2345678901234567",
            "0.1",
            "1e10",
            "1E+10",
            "-1.5e-3",
            "9007199254740993",
            "123456789012345678",
            "999999999999999999",
            "0.5000000000000000",
            "3.141592653589793",
        ] {
            assert_eq!(
                jq_literal_text_to_f64(short).map(f64::to_bits),
                Some(short.parse::<f64>().unwrap().to_bits()),
                "{short} has at most 17 significant digits and must take the plain parse"
            );
        }
        // A `+`-signed literal reaches this helper only through
        // `parse_i64_or_f64_in` on text a caller has not peeled; the sign
        // is read the same way `-` is.
        assert_eq!(
            jq_literal_text_to_f64("+2.7293109604053567083").map(f64::to_bits),
            Some(2.7293109604053565f64.to_bits())
        );
        assert_eq!(
            parse_i64_or_f64_in::<JqSemantics>("+123456789012345678901"),
            Some(NumberRepr::Float(1.2345678901234568e20))
        );
        assert_eq!(
            parse_i64_or_f64_in::<JqSemantics>("123"),
            Some(NumberRepr::Int(123))
        );
        assert_eq!(significant_digit_count("007.500"), 4);
        assert_eq!(significant_digit_count("1e400"), 1);
        assert_eq!(significant_digit_count("0.000"), 0);
        assert_eq!(significant_digit_count("-.5"), 1);
        assert_eq!(significant_digit_count("123456789012345678"), 18);
        assert_eq!(jq_literal_text_to_f64("abc"), None);
        assert_eq!(jq_literal_text_to_f64(""), None);
        // A malformed span past 17 digits is not a number either (code
        // review of #2936: an earlier revision read a valid prefix out of
        // these and fabricated a value where the funnels answer #966's
        // `null`); the short spellings never reached the slow path.
        for malformed in [
            "123456789012345678901e",
            "123456789012345678901e+",
            "123456789012345678901.2.3",
            "1.23456789012345678901e5e5",
            "123456789012345678901-2",
            "123456789012345678901e5x",
        ] {
            assert_eq!(jq_literal_text_to_f64(malformed), None, "{malformed}");
            assert_eq!(
                parse_i64_or_f64_in::<JqSemantics>(malformed),
                parse_i64_or_f64(malformed),
                "{malformed}: both modes must refuse it"
            );
        }
    }

    /// #2906: property check of [`jq_literal_int_to_f64`] over seeded
    /// pseudo-random `i64`s spanning every magnitude -- against the
    /// independent string-based rounding above, sign symmetry, the
    /// "already a double, so a no-op" lemma the helper's soundness rests
    /// on, monotonicity, and yq mode's untouched plain cast.
    #[test]
    fn test_jq_literal_int_to_f64_properties_2906() {
        use rand::{Rng, SeedableRng};
        use rand_chacha::ChaCha8Rng;
        let mut rng = ChaCha8Rng::seed_from_u64(0x2906_2906_2906_2906);
        let mut previous: Option<(i64, f64)> = None;
        for i in 0..20_000 {
            // Spread the samples across the 18/19-digit band and below it,
            // rather than letting a uniform u64 land past 10^18 nearly every
            // time.
            let raw = rng.next_u64();
            let n = match i % 4 {
                0 => (raw % 1_000_000_000_000_000_000) as i64,
                1 => (raw % 100_000_000_000_000_000) as i64 + 100_000_000_000_000_000,
                2 => raw as i64,
                _ => (raw % 1_000_000_000_000_000_000) as i64 + 1_000_000_000_000_000_000,
            };
            let got = jq_literal_int_to_f64(n);
            assert_eq!(
                got.to_bits(),
                round_decimal_string_to_17_digits(n).to_bits(),
                "integer and string roundings disagree at {n}"
            );
            if let Some(negated) = n.checked_neg().filter(|_| n != 0) {
                assert_eq!(
                    jq_literal_int_to_f64(negated).to_bits(),
                    (-got).to_bits(),
                    "not sign-symmetric at {n}"
                );
            }
            let as_double = n as f64;
            if as_double as i64 == n {
                assert_eq!(
                    got.to_bits(),
                    as_double.to_bits(),
                    "an exactly representable {n} must round to itself"
                );
            }
            assert_eq!(
                int_to_f64::<YqSemantics>(n).to_bits(),
                as_double.to_bits(),
                "yq mode must stay a plain cast at {n}"
            );
            assert_eq!(int_to_f64::<JqSemantics>(n).to_bits(), got.to_bits());
            if let Some((prev_n, prev_got)) = previous {
                if prev_n <= n {
                    assert!(prev_got <= got, "not monotone: {prev_n} -> {n}");
                } else {
                    assert!(prev_got >= got, "not monotone: {prev_n} -> {n}");
                }
            }
            previous = Some((n, got));
        }
    }

    #[test]
    fn test_number_repr_is_none_for_non_numeric_variants() {
        assert_eq!(OwnedValue::Null.number_repr(), None);
        assert_eq!(OwnedValue::Bool(true).number_repr(), None);
        assert_eq!(OwnedValue::String("x".into()).number_repr(), None);
        assert_eq!(OwnedValue::array().number_repr(), None);
        assert_eq!(OwnedValue::object().number_repr(), None);
    }

    #[test]
    fn test_number_literal_type_name_and_conversions() {
        let lit = OwnedValue::from_number_literal::<JqSemantics>("1e100");
        assert_eq!(lit.type_name(), "number");
        assert_eq!(lit.as_f64(), Some(1e100));
        assert_eq!(lit.as_i64(), None); // not integral

        let int_lit = OwnedValue::from_number_literal::<JqSemantics>("42");
        assert_eq!(int_lit.as_i64(), Some(42));
        assert_eq!(int_lit.as_f64(), Some(42.0));

        // A NumberLiteral backed by an integral Float representation also
        // converts to i64, just like plain OwnedValue::Float does.
        let float_int_lit = OwnedValue::from_number_literal::<JqSemantics>("2.0");
        assert_eq!(float_int_lit.as_i64(), Some(2));
    }

    #[test]
    fn test_number_literal_to_json_preserves_source_spelling() {
        // Preserved verbatim where jq's own canonical formatting agrees with
        // the source text...
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("42").to_json(),
            "42"
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1.0").to_json(),
            "1.0"
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("-0.0").to_json(),
            "-0.0"
        );
        // ...and reformatted into jq's canonical spelling where it doesn't --
        // this is the exact repro from #387, pinned against jq-1.7.1.
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1e100").to_json(),
            "1E+100"
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1e-7").to_json(),
            "1E-7"
        );
    }

    #[test]
    fn test_number_literal_to_json_overflow_to_infinity_echoes_mantissa_1087() {
        // "1e400" overflows f64 to infinity during parsing even though the
        // source text is a normal-looking (if extreme) JSON number token.
        // Unlike a bare computed `Float` (which has no source text and
        // renders `DBL_MAX` text), a `NumberLiteral` still has one to fall
        // back to -- confirmed live against jq 1.7.1, `1e400 | .` (identity)
        // echoes `1E+400`, not `null` (#1087; this test's own name/premise
        // predates that finding).
        let lit = OwnedValue::from_number_literal::<JqSemantics>("1e400");
        assert!(matches!(
            lit,
            OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if f.is_infinite()
        ));
        assert_eq!(lit.to_json(), "1E+400");
    }

    #[test]
    fn test_computed_float_to_json_infinity_is_dbl_max_text_1087() {
        // A genuinely *computed* Infinity (no source literal to echo, e.g.
        // the `infinite` builtin or an arithmetic overflow) renders jq's own
        // `DBL_MAX` text instead -- confirmed live against jq 1.7.1, `null |
        // infinite` is `1.7976931348623157e+308`.
        assert_eq!(
            OwnedValue::Float(f64::INFINITY).to_json(),
            "1.7976931348623157e+308"
        );
        assert_eq!(
            OwnedValue::Float(f64::NEG_INFINITY).to_json(),
            "-1.7976931348623157e+308"
        );
        // NaN still has no fallback text in either case and stays `null`.
        assert_eq!(OwnedValue::Float(f64::NAN).to_json(), "null");
    }

    #[test]
    fn test_nan_sentinel_is_unparseable_as_a_real_number() {
        // Load-bearing for #472: `NAN_SENTINEL` is only safe to reserve as an
        // out-of-band NaN marker because it can never arise from a
        // legitimately formatted number -- both parses must fail today.
        assert!(NAN_SENTINEL.parse::<f64>().is_err());
        assert!(NAN_SENTINEL.parse::<i64>().is_err());
    }

    /// #2902: yq's JSON decoder types a whole-valued float as an int, with
    /// Go's saturating `int64` round-trip deciding the boundary -- every
    /// row captured from yq v4.53.3 with `-p json` (`.x | type` / `.x`).
    #[test]
    fn test_from_number_literal_plain_types_a_whole_json_float_as_int_2902() {
        for (literal, want) in [
            ("1.0", OwnedValue::Int(1)),
            ("1e2", OwnedValue::Int(100)),
            ("-0.0", OwnedValue::Int(0)),
            ("20000000000.0", OwnedValue::Int(20_000_000_000)),
            ("9223372036854775808.0", OwnedValue::Int(i64::MAX)),
            ("100000000000000000000", OwnedValue::Float(1e20)),
            ("1e19", OwnedValue::Float(1e19)),
            ("1e300", OwnedValue::Float(1e300)),
            ("2.5", OwnedValue::Float(2.5)),
            ("7", OwnedValue::Int(7)),
        ] {
            let got = OwnedValue::from_number_literal_plain(literal);
            assert_eq!(format!("{got:?}"), format!("{want:?}"), "{literal}");
        }
    }

    /// #3577: the cursor route's JSON scalars (`resolve_plain_sourced` with the
    /// JSON flag) and the DOM route's (`from_number_literal_plain`) type every
    /// literal alike -- they shared one rule in spirit and two copies in code
    /// until the cursor route typed `2.0`, `1e2` and `-0.0` as floats -- and a
    /// YAML document's whole float stays a float, as go-yaml has it.
    #[test]
    fn test_cursor_and_dom_routes_type_a_json_number_alike_3577() {
        use crate::yaml::{resolve_plain_sourced, ResolvedScalar};
        for literal in [
            "2.0",
            "-0.0",
            "0.0",
            "1e2",
            "-5.0",
            "20000000000.0",
            "9223372036854775808.0",
            "-9223372036854775808.0",
            "1e19",
            "1e20",
            "1e300",
            "2.5",
            "-0.5",
            "0",
            "-0",
            "3",
            "9223372036854775807",
        ] {
            let dom = OwnedValue::from_number_literal_plain(literal);
            let cursor = resolve_plain_sourced(literal, true);
            // Both print as `Int(n)` or `Float(f)`.
            assert_eq!(format!("{dom:?}"), format!("{cursor:?}"), "{literal}");
        }
        for literal in ["2.0", "1e2", "-0.0", "9223372036854775808.0"] {
            let is_float = matches!(
                resolve_plain_sourced(literal, false),
                ResolvedScalar::Float(_)
            );
            assert!(is_float, "{literal} is a float in a YAML document");
        }
    }

    /// Reads the single number `text` the way the reindex bridge's reparse
    /// does: through an index built over bridge text
    /// ([`JsonIndex::build_reindex`](crate::json::JsonIndex::build_reindex)),
    /// then [`OwnedValue::from_json_number`] -- the only route under which a
    /// bridge token decodes (#3034).
    fn read_as_bridge_text<S: EvalSemantics>(text: &str) -> OwnedValue {
        let json = format!("[{text}]");
        let bytes = json.as_bytes();
        let index = crate::json::JsonIndex::build_reindex(bytes);
        let root = index.root(bytes);
        let crate::json::StandardJson::Number(n) = root.first_child().expect("one element").value()
        else {
            panic!("{text} is not a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion the calling test makes"
        };
        OwnedValue::from_json_number::<S>(&n)
    }

    /// #2902: the bridge's computed-float token materializes as a bare
    /// `Float`, never as a `NumberLiteral` carrying the token's text, when
    /// read back as bridge text -- exactly like the overflow sentinels
    /// beside it.
    #[test]
    fn test_bridge_read_decodes_the_computed_float_token_2902() {
        for f in [1.0, -0.0, 0.5, 2e16, 5e-6] {
            let token = crate::json::validate::computed_float_token(f);
            let got = read_as_bridge_text::<JqSemantics>(&token);
            assert!(
                matches!(got, OwnedValue::Float(back) if back.to_bits() == f.to_bits()),
                "{token} materialized as {got:?}"
            );
        }
        // A genuine literal that merely ends in `e0` is still a literal.
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"1e0"),
            OwnedValue::from_number_literal::<JqSemantics>("1e0")
        );
        assert!(matches!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"1e0"),
            OwnedValue::NumberLiteral(_, _)
        ));
    }

    /// #1356: jq's number model reads a spelled integer only where a YAML document can hold one as
    /// an integer (`0x1f`, `0o17`, and the `0x-54` yq's arithmetic writes); the underscore and
    /// upper-case-prefix forms `tonumber` accepts in yq stay no number there.
    #[test]
    fn test_jq_mode_reads_only_yaml_resolvable_spelled_integers_1356() {
        for (text, number) in [("0x1f", 31), ("0o17", 15), ("0x-54", -84)] {
            assert_eq!(
                OwnedValue::from_number_literal::<JqSemantics>(text),
                OwnedValue::Int(number),
                "{text}"
            );
            assert_eq!(
                OwnedValue::from_number_literal::<YqSemantics>(text).to_json_yq(),
                number.to_string(),
                "{text}"
            );
        }
        for text in ["1_000", "0X10", "0x_1"] {
            assert_eq!(
                OwnedValue::from_number_literal::<JqSemantics>(text),
                OwnedValue::Null,
                "{text}"
            );
            let kept = matches!(
                OwnedValue::from_number_literal::<YqSemantics>(text),
                OwnedValue::NumberLiteral(NumberRepr::Int(_), _)
            );
            assert!(kept, "{text}");
        }
    }

    /// #2802: the bridge's spelling token reads back as the text it stands for, never as a
    /// `NumberLiteral` carrying the token's digits -- and, until a spelled variant exists, as the
    /// literal parse of that text. A document spelling the same bytes is no token (#3034).
    #[test]
    fn test_bridge_read_decodes_the_spelling_token_2802() {
        for (spelling, shape) in [("007", "7"), (".5", "0.5"), ("1e3", "1E+3"), ("~", "null")] {
            let token = crate::json::validate::spelling_token(spelling);
            let got = read_as_bridge_text::<YqSemantics>(&token);
            assert_eq!(got.to_json(), shape, "{spelling} -> {token} -> {got:?}");
            assert!(!format!("{got:?}").contains(&token), "{token}: {got:?}");
        }
    }

    /// #2802: a YAML integer written `0x1f` or `0o17` renders as the number in a message or a jq
    /// -style echo, not as its text with the `0` read as an insignificant leading zero (`x1f`).
    #[test]
    fn test_jq_compat_format_reads_prefixed_integers_2802() {
        for (text, rendered) in [("0x1f", "31"), ("0o17", "15"), ("0x1e", "30"), ("007", "7")] {
            assert_eq!(format_number_jq_compat(text.as_bytes()), rendered, "{text}");
            assert_eq!(
                format_number_for_preview(text.as_bytes()),
                rendered,
                "{text}"
            );
        }
        // A prefix with nothing to read after it is best-effort text, never a panic.
        assert_ne!(format_number_jq_compat(b"0xzz"), "");
        // The message rendering of a spelled integer is the number.
        assert_eq!(
            OwnedValue::NumberLiteral(NumberRepr::Int(31), "0x1f".into())
                .number_str()
                .as_deref(),
            Some("31")
        );
        // Not a prefixed integer: an exponent form and a sign keep their ordinary reading.
        assert_eq!(format_number_jq_compat(b"1e3"), "1E+3");
        assert_eq!(format_number_jq_compat(b"+5"), "5");
    }

    /// jq compares a parsed NaN by instance (#3309): the same token is
    /// equal, anything else -- another token, a computed NaN, yq's rule --
    /// is not.
    #[test]
    fn test_nan_instance_equality_3309() {
        let a = OwnedValue::document_nan_instance(false, 0x1000);
        let a_again = OwnedValue::document_nan_instance(false, 0x1000);
        let b = OwnedValue::document_nan_instance(false, 0x1001);
        let computed = OwnedValue::Float(f64::NAN);
        // Same token: one instance, under jq's rule only.
        assert!(same_nan_instance(&a, &a_again));
        assert!(owned_value_eq::<JqSemantics>(&a, &a_again));
        assert!(owned_value_eq::<JqSemantics>(
            &OwnedValue::array_from(vec![a.clone()]),
            &OwnedValue::array_from(vec![a_again.clone()])
        ));
        // Different tokens, or a computed NaN on either side: never equal.
        assert!(!owned_value_eq::<JqSemantics>(&a, &b));
        assert!(!owned_value_eq::<JqSemantics>(&a, &computed));
        assert!(!owned_value_eq::<JqSemantics>(&computed, &computed));
        // Collapsing for arithmetic drops the identity.
        let plain = a.clone().into_plain_number();
        assert!(!owned_value_eq::<JqSemantics>(&plain, &plain.clone()));
        // yq's strict rule never consults it.
        assert!(!owned_value_eq::<YqSemantics>(&a, &a_again));
        // Fresh instances are distinct from each other and from addresses.
        let f1 = OwnedValue::fresh_nan_instance(false);
        let f2 = OwnedValue::fresh_nan_instance(false);
        assert!(owned_value_eq::<JqSemantics>(&f1, &f1.clone()));
        assert!(!owned_value_eq::<JqSemantics>(&f1, &f2));
        // Ordering is unchanged: NaN sorts below NaN, itself included.
        assert_eq!(
            jq_numeric_cmp(&a, &a_again),
            Some(core::cmp::Ordering::Less)
        );
        // It prints as any NaN, and the sign survives.
        assert_eq!(a.to_json(), "null");
        assert!(matches!(
            OwnedValue::document_nan_instance(true, 0x1000),
            OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() && f.is_sign_negative()
        ));
    }

    /// jq's `jv_equal` answers `true` for one allocation before looking
    /// inside it (#3069): two handles on one array or object holding a
    /// computed NaN are equal in jq mode, at any depth. A structurally equal
    /// copy is not, yq stays structural, and ordering never short-circuits.
    #[test]
    fn test_container_identity_short_circuits_jq_equality_3069() {
        let nan = OwnedValue::Float(f64::NAN);
        let array = OwnedValue::array_from(vec![nan.clone()]);
        let object = OwnedValue::object_from([("a".to_string(), nan.clone())]);
        for (value, copy) in [
            (&array, OwnedValue::array_from(vec![nan.clone()])),
            (
                &object,
                OwnedValue::object_from([("a".to_string(), nan.clone())]),
            ),
        ] {
            let handle = value.clone();
            assert!(owned_value_eq::<JqSemantics>(value, &handle));
            assert!(jq_identical::<JqSemantics>(value, &handle));
            // The shortcut applies below the root too: two wrappers sharing
            // one child compare equal through it.
            assert!(owned_value_eq::<JqSemantics>(
                &OwnedValue::array_from(vec![value.clone()]),
                &OwnedValue::array_from(vec![handle.clone()])
            ));
            // A copy with the same contents is a different allocation.
            assert!(!owned_value_eq::<JqSemantics>(value, &copy));
            assert!(!jq_identical::<JqSemantics>(value, &copy));
            // yq compares structurally: `.a == .a` on `a: [.nan]` is `false`.
            assert!(!owned_value_eq::<YqSemantics>(value, &handle));
            assert!(!jq_identical::<YqSemantics>(value, &handle));
            // Ordering has no identity check: `[nan] | . < .` is `true`.
            assert_eq!(
                crate::jq::eval::compare_values::<JqSemantics>(value, &handle),
                core::cmp::Ordering::Less
            );
        }
        // Scalars fall back to the parsed-NaN instance rule (#3309).
        assert!(!jq_identical::<JqSemantics>(&nan, &nan.clone()));
        let parsed = OwnedValue::document_nan_instance(false, 0x1000);
        assert!(jq_identical::<JqSemantics>(&parsed, &parsed.clone()));
        assert!(!jq_identical::<YqSemantics>(&parsed, &parsed.clone()));
    }

    /// The reindex and input bridges carry a parsed NaN's instance through
    /// their text (#3309); a computed NaN still writes the plain sentinel.
    #[test]
    fn test_nan_instance_survives_the_bridges_3309() {
        let a = OwnedValue::document_nan_instance(true, 0x2468);
        for text in [
            a.to_json_for_reindex::<JqSemantics>().expect("in range"),
            a.to_json_input_bridge(),
        ] {
            assert!(text.starts_with(&format!("{NAN_SENTINEL}e")), "{text}");
            assert_eq!(
                OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes()),
                OwnedValue::Null,
                "{text} is not user text"
            );
            let back = read_as_bridge_text::<JqSemantics>(&text);
            assert!(same_nan_instance(&a, &back), "{text}: {back:?}");
        }
        assert_eq!(
            OwnedValue::Float(f64::NAN)
                .to_json_for_reindex::<JqSemantics>()
                .expect("in range"),
            NAN_SENTINEL
        );
        // A token whose bits are not a tagged NaN is not a NaN token.
        for text in [
            format!("{NAN_SENTINEL}e{}", f64::NAN.to_bits()),
            format!("{NAN_SENTINEL}e1"),
            format!("{NAN_SENTINEL}e"),
            format!("{NAN_SENTINEL}e1x"),
            format!("{NAN_SENTINEL}e99999999999999999999999"),
        ] {
            assert_eq!(parse_nan_instance_token(text.as_bytes()), None, "{text}");
        }
    }

    /// A fresh parse re-keys every NaN it built, containers included, and
    /// leaves a value without one untouched (#3309).
    #[test]
    fn test_with_fresh_nan_instances_rekeys_every_nan_3309() {
        let a = OwnedValue::document_nan_instance(false, 0x10);
        let mut fields = IndexMap::new();
        fields.insert("k".to_string(), a.clone());
        let value = OwnedValue::array_from(vec![
            a.clone(),
            OwnedValue::object_from(fields),
            OwnedValue::Int(1),
        ]);
        // Text that cannot spell a NaN is trusted to have made none.
        assert!(same_nan_instance(
            &value
                .clone()
                .with_fresh_nan_instances(b"[1]")
                .as_array()
                .expect("array")[0],
            &a
        ));
        let fresh = value.with_fresh_nan_instances(b"[NaN]");
        let items = fresh.as_array().expect("array");
        let nested = items[1].as_object().expect("object")["k"].clone();
        assert!(!same_nan_instance(&items[0], &a));
        assert!(!same_nan_instance(&nested, &a));
        assert!(!same_nan_instance(&items[0], &nested));
        assert_eq!(items[2], OwnedValue::Int(1));
        let plain = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        assert_eq!(plain.clone().with_fresh_nan_instances(b"[nan]"), plain);
    }

    /// #3034: `from_number_bytes` reads user text, so the bridge's tokens are
    /// ordinary malformed spans there -- `Null`, exactly like their nearest
    /// non-token sibling spellings -- and only the bridge read
    /// ([`read_as_bridge_text`]) decodes them. Neither side touches the
    /// spellings jq itself reads as numbers.
    #[test]
    fn test_from_number_bytes_does_not_decode_bridge_tokens_3034() {
        let tokens = [
            NAN_SENTINEL.to_string(),
            INFINITY_SENTINEL.to_string(),
            NEG_INFINITY_SENTINEL.to_string(),
            crate::json::validate::computed_float_token(1.0),
            crate::json::validate::computed_float_token(-2.5e-7),
        ];
        for token in &tokens {
            assert_eq!(
                OwnedValue::from_number_bytes::<JqSemantics>(token.as_bytes()),
                OwnedValue::Null,
                "{token} as user text"
            );
            let got = read_as_bridge_text::<JqSemantics>(token);
            assert!(
                matches!(got, OwnedValue::Float(_)),
                "{token} as bridge text"
            );
        }
        for sibling in ["9e999e998", "8e999e998", "-8e999e998", "1e0e1"] {
            assert_eq!(
                OwnedValue::from_number_bytes::<JqSemantics>(sibling.as_bytes()),
                OwnedValue::Null,
                "{sibling}"
            );
        }
        // Signed tokens a `+` peel could expose stay user text too (#2877).
        for plus in ["+9e999e999", "+8e999e999", "+1e0e0"] {
            assert_eq!(
                OwnedValue::from_number_bytes::<JqSemantics>(plus.as_bytes()),
                OwnedValue::Null,
                "{plus}"
            );
        }
        // Real jq number spellings read identically on both routes, except
        // that a cursor read of a NaN spelling is a parse instance (#3309),
        // the same NaN once collapsed.
        for text in ["nan", "sNaN0"] {
            let read = read_as_bridge_text::<JqSemantics>(text);
            assert!(
                matches!(&read, OwnedValue::NumberLiteral(NumberRepr::Float(f), t) if f.is_nan() && &**t == "null"),
                "{text}: {read:?}"
            );
            assert!(
                matches!(read.into_plain_number(), OwnedValue::Float(f) if f.is_nan()),
                "{text}"
            );
        }
        for text in ["-Infinity", "+1.5", ".5", "007", "1.e5", "1e0"] {
            assert_eq!(
                format!("{:?}", read_as_bridge_text::<JqSemantics>(text)),
                format!(
                    "{:?}",
                    OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes())
                ),
                "{text}"
            );
        }
    }

    /// #3069: `bridge_provenance` places each container of a bridge document
    /// by arithmetic over the source value (a node per value and per object
    /// key, the `k`th opening at BP position `2k - depth`), never by reading
    /// the document. This is the oracle for that arithmetic: over random
    /// trees holding every scalar spelling the bridge writes (a computed and
    /// a parsed NaN, both infinities, a computed float, literals, escaped
    /// strings and keys, empty containers), the positions it computes are
    /// exactly the index's own container positions in document order, and
    /// every container it records as round-tripping is what a fresh walk of
    /// that node builds.
    #[cfg(feature = "std")]
    #[test]
    fn bridge_provenance_positions_match_the_index_3069() {
        use crate::json::light::JsonCursor;
        fn containers(c: JsonCursor<'_>, out: &mut Vec<(usize, OwnedValue)>) {
            if matches!(
                c.value(),
                crate::json::StandardJson::Array(_) | crate::json::StandardJson::Object(_)
            ) {
                let fresh =
                    crate::jq::eval_generic::to_owned_cursor::<crate::jq::JqSemantics, _>(&c)
                        .expect("bridge text decodes");
                out.push((c.bp_position(), fresh));
            }
            let mut child = c.first_child();
            while let Some(x) = child {
                containers(x, out);
                child = x.next_sibling();
            }
        }
        let mut seed: u64 = 0x3069;
        let mut next = move |n: u64| {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (seed >> 33) % n
        };
        fn tree(depth: usize, next: &mut dyn FnMut(u64) -> u64) -> OwnedValue {
            let pick = if depth >= 4 { next(10) } else { next(13) };
            match pick {
                0 => OwnedValue::Null,
                1 => OwnedValue::Bool(next(2) == 0),
                2 => OwnedValue::Int(next(1000) as i64 - 500),
                3 => OwnedValue::Float(f64::NAN),
                4 => OwnedValue::Float(if next(2) == 0 {
                    f64::INFINITY
                } else {
                    f64::NEG_INFINITY
                }),
                5 => OwnedValue::Float(0.25 * next(9) as f64 + 0.1),
                6 => OwnedValue::NumberLiteral(NumberRepr::Int(7), "7".into()),
                7 => OwnedValue::NumberLiteral(NumberRepr::Float(1.5), "1.50".into()),
                8 => OwnedValue::String(
                    ["", "a", "q\"u", "\\", "\u{1}", "é"][next(6) as usize].into(),
                ),
                // A parsed NaN: the one scalar the bridge does not round-trip, so
                // the table records `None` for it and every container around it.
                9 => OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into()),
                10 | 11 => {
                    OwnedValue::array_from((0..next(4)).map(|_| tree(depth + 1, next)).collect())
                }
                _ => OwnedValue::object_from(
                    (0..next(4))
                        .map(|i| (alloc::format!("k{i}\"{}", next(3)), tree(depth + 1, next))),
                ),
            }
        }
        for _ in 0..400 {
            let source = OwnedValue::array_from(vec![tree(0, &mut next), tree(1, &mut next)]);
            let doc = source
                .reindexed::<crate::jq::JqSemantics>()
                .expect("shallow");
            let mut actual = Vec::new();
            containers(doc.root(), &mut actual);
            let table = bridge_provenance::table_of(&source);
            assert_eq!(
                table.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
                actual.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
                "positions for {}",
                doc.text() // patchcov: coverage tolerate-line reason="failure message for the assertion this #3069 test exists to make"
            );
            for (position, recorded) in &table {
                let descended =
                    crate::jq::eval::bridge_provenance_descend(&source, doc.root(), *position);
                assert_eq!(
                    alloc::format!("{descended:?}"),
                    alloc::format!("{recorded:?}"),
                    "descent to {position} of {}",
                    doc.text() // patchcov: coverage tolerate-line reason="failure message for the assertion this #3069 test exists to make"
                );
            }
            for ((position, recorded), (_, fresh)) in table.iter().zip(&actual) {
                if let Some(recorded) = recorded {
                    assert!(
                        bridge_round_trip_eq(recorded, fresh),
                        "container at {position} of {}: {recorded:?} vs {fresh:?}",
                        doc.text() // patchcov: coverage tolerate-line reason="failure message for the assertion this #3069 test exists to make"
                    );
                }
            }
        }
        // A parsed NaN is the one scalar the bridge does not round-trip
        // unchanged, so neither it nor any container around it is recorded.
        let parsed_nan = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into());
        let source = OwnedValue::array_from(vec![
            OwnedValue::array_from(vec![parsed_nan]),
            OwnedValue::array_from(vec![OwnedValue::Int(1)]),
        ]);
        let recorded: Vec<bool> = bridge_provenance::table_of(&source)
            .iter()
            .map(|(_, v)| v.is_some())
            .collect();
        assert_eq!(recorded, [false, false, true]);
    }

    /// #3069: with a bridge document live, a container read from any *other*
    /// document -- one that keeps no provenance, like the input document or a
    /// sibling's -- is read fresh, and a descent aimed at an object key's own
    /// node (never a container's) finds nothing to share.
    #[cfg(feature = "std")]
    #[test]
    fn bridge_provenance_ignores_other_documents_and_key_nodes_3069() {
        use crate::json::StandardJson;
        let source = OwnedValue::array_from(vec![OwnedValue::object_from([(
            "a".to_string(),
            OwnedValue::array_from(vec![OwnedValue::Int(1)]),
        )])]);
        let bridge = source
            .reindexed::<crate::jq::JqSemantics>()
            .expect("shallow");
        let other = source
            .reindexed_without_provenance::<crate::jq::JqSemantics>()
            .expect("shallow");
        assert!(bridge_provenance::active());

        let read = |doc: &ReindexedDoc| {
            crate::jq::eval::bridge_shared_for_value::<crate::jq::JqSemantics, _>(
                &doc.root().value(),
            )
        };
        assert!(matches!(bridge.root().value(), StandardJson::Array(_)));
        assert!(read(&bridge).is_some(), "the registered document shares");
        assert!(read(&other).is_none(), "an unregistered document does not");

        // The object's first child is its key `"a"`, ahead of the array.
        let table = bridge_provenance::table_of(&source);
        let (object, array) = (table[1].0, table[2].0);
        let key = object + 1;
        assert!(key < array);
        assert!(crate::jq::eval::bridge_provenance_descend(&source, bridge.root(), key).is_none());
        assert!(
            crate::jq::eval::bridge_provenance_descend(&source, bridge.root(), array).is_some()
        );
    }

    /// #3491: an *empty* container of a bridge document shares its source
    /// storage only when something can ask about the identity it buys -- an
    /// `as` binding in scope, or a program that reads a variable in a
    /// path-mode argument. With neither, the lookup (a binary search over
    /// every container, then a refcount bump on cold storage) cost 5-8% on an
    /// empty-heavy `-n input` corpus for nothing; a non-empty container
    /// shares either way (#3069).
    // The empty-container tag lives in a BP position's top bit (#3180): on a
    // narrower target an empty list retains no cursor and never shares.
    #[cfg(all(feature = "std", target_pointer_width = "64"))]
    #[test]
    fn bridge_provenance_of_an_empty_container_needs_something_to_ask_3491() {
        use crate::jq::eval_generic::{run_in_anchor_scope, AnchorScope};
        use crate::jq::expr::BindOrigin;
        let source = OwnedValue::array_from(vec![
            OwnedValue::array_from(vec![]),
            OwnedValue::object_from(Vec::<(String, OwnedValue)>::new()),
            OwnedValue::array_from(vec![OwnedValue::Int(1)]),
        ]);
        let doc = source
            .reindexed::<crate::jq::JqSemantics>()
            .expect("shallow");
        let read = |child: usize| {
            let value = doc.root().children().nth(child).expect("child").value();
            crate::jq::eval::bridge_shared_for_value::<crate::jq::JqSemantics, _>(&value)
        };
        assert!(!crate::jq::eval_generic::embed_table_active());

        // Nothing can ask: no binding, and no variable in a path argument.
        run_in_anchor_scope(AnchorScope::Off, || {
            assert!(read(0).is_none(), "an empty array is read fresh");
            assert!(read(1).is_none(), "an empty object is read fresh");
            assert!(read(2).is_some(), "a non-empty array still shares");
        });

        // A resolver may certify a marker, or no entry point decided.
        for scope in [AnchorScope::On, AnchorScope::Unknown] {
            run_in_anchor_scope(scope, || {
                assert!(read(0).is_some(), "{scope:?}: an empty array shares");
                assert!(read(1).is_some(), "{scope:?}: an empty object shares");
            });
        }

        // A binding is in scope, whatever the program reads.
        let origin = BindOrigin::Node {
            node: usize::MAX,
            document: usize::MAX,
        };
        let mut bound = OwnedValue::array_from(vec![]);
        let _guard = crate::jq::eval_generic::embed_table_push::<crate::jq::JqSemantics>(
            Some(&origin),
            &mut bound,
        )
        .expect("a container binding is registered");
        run_in_anchor_scope(AnchorScope::Off, || {
            assert!(
                matches!(read(0), Some(OwnedValue::Array(shared)) if shared.is_empty()),
                "an empty array shares while a binding is in scope"
            );
            assert!(
                matches!(read(1), Some(OwnedValue::Object(shared)) if shared.is_empty()),
                "an empty object shares while a binding is in scope"
            );
        });
    }

    /// [`OwnedValue::input_bridge_doc`] is the exact `to_json_input_bridge` +
    /// `JsonIndex::build_reindex` pair `evaluate_input_streaming`
    /// (`src/bin/succinctly/jq_runner.rs`) used to spell out by hand, bundled
    /// so the flag can't be forgotten (#3034): `text()` is the same string
    /// `to_json_input_bridge` alone would have produced, and a cursor over
    /// `root()` decodes the bridge's tokens the same way
    /// [`reindexed`](OwnedValue::reindexed)'s does.
    #[test]
    fn test_input_bridge_doc_pairs_bridge_text_with_its_flagged_index_3034() {
        let input = OwnedValue::array_from(vec![OwnedValue::Float(f64::NAN), OwnedValue::Int(1)]);
        let doc = input.input_bridge_doc();
        assert_eq!(doc.text(), input.to_json_input_bridge());

        let mut children = doc.root().children();
        let crate::json::StandardJson::Number(nan) = children.next().expect("nan element").value()
        else {
            panic!("expected a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion this #3034 test exists to make"
        };
        assert!(nan.as_f64().is_ok_and(f64::is_nan));

        let crate::json::StandardJson::Number(one) = children.next().expect("int element").value()
        else {
            panic!("expected a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion this #3034 test exists to make"
        };
        assert_eq!(one.bridge_value(), None, "1 is not a bridge token");
        assert_eq!(one.as_f64(), Ok(1.0));
    }

    /// #2877: decNumber's special values materialize as the same bare
    /// `Float` the `nan`/`infinite` builtins produce -- never a
    /// `NumberLiteral` carrying the word -- and a leading `+` stores the
    /// *unsigned* text, composing with every lenient escape. Rows captured
    /// from jq 1.7.1 (`printf '[%s]' | jq -c '.[0] | [., type, isnan]'`).
    #[test]
    fn test_from_number_bytes_reads_decnumber_specials_and_leading_plus_2877() {
        for word in [
            "nan", "NaN", "-nan", "+nan", "nan0", "sNaN", "SNAN0", "-sNaN",
        ] {
            assert!(
                matches!(OwnedValue::from_number_bytes::<JqSemantics>(word.as_bytes()), OwnedValue::Float(f) if f.is_nan()),
                "{word}"
            );
        }
        // #7469: an infinity is decNumber's literal, which compares past every finite literal.
        for (word, negative) in [
            ("inf", false),
            ("Infinity", false),
            ("iNfInItY", false),
            ("+inf", false),
            ("-inf", true),
            ("-Infinity", true),
        ] {
            let read = OwnedValue::from_number_bytes::<JqSemantics>(word.as_bytes());
            assert_eq!(read, OwnedValue::parsed_infinity(negative), "{word}");
            assert!(
                matches!(&read, OwnedValue::NumberLiteral(NumberRepr::Float(f), text)
                    if f.is_infinite() && f.is_sign_negative() == negative && is_parsed_infinity(*f, text)),
                "{word}"
            );
            let past_dbl_max = OwnedValue::from_number_bytes::<JqSemantics>(if negative {
                b"-1e1000"
            } else {
                b"1e1000"
            });
            let expected = if negative {
                core::cmp::Ordering::Less
            } else {
                core::cmp::Ordering::Greater
            };
            assert_eq!(
                jq_numeric_cmp(&read, &past_dbl_max),
                Some(expected),
                "{word}"
            );
            let computed = OwnedValue::Float(if negative {
                f64::NEG_INFINITY
            } else {
                f64::INFINITY
            });
            assert_eq!(
                jq_numeric_cmp(&read, &computed),
                Some(core::cmp::Ordering::Equal),
                "{word}"
            );
            assert_eq!(
                format_number_jq_compat(word.as_bytes()),
                infinite_float_preview_text(negative)
            );
        }
        // yq's number model keeps the bare double.
        assert_eq!(
            OwnedValue::from_number_bytes::<YqSemantics>(b"Infinity"),
            OwnedValue::Float(f64::INFINITY)
        );
        // `+X` is `X`, stored unsigned: the strict grammar and the three
        // lenient escapes (leading dot, leading zero, trailing dot before
        // an exponent) each hold through the peel, and compose.
        for (signed, unsigned) in [
            ("+1", "1"),
            ("+0", "0"),
            ("+01", "01"),
            ("+.5", ".5"),
            ("+1.500", "1.500"),
            ("+1e400", "1e400"),
            ("+1.e5", "1.e5"),
            ("+.5e3", ".5e3"),
            ("+007.e5", "007.e5"),
        ] {
            let got = OwnedValue::from_number_bytes::<JqSemantics>(signed.as_bytes());
            assert_eq!(
                got,
                OwnedValue::from_number_literal::<JqSemantics>(unsigned),
                "{signed}"
            );
            assert!(matches!(got, OwnedValue::NumberLiteral(..)), "{signed}");
            assert_eq!(
                got.to_json(),
                OwnedValue::from_number_bytes::<JqSemantics>(unsigned.as_bytes()).to_json(),
                "`+X` must print as `X`: {signed}"
            );
        }
        // The peel never reaches the bridge-token checks: user text spelling
        // a token with a `+` in front degrades exactly as `+1.2.3` does
        // (#966's `null`), never to a NaN, an infinity or a computed float.
        for text in ["+9e999e999", "+8e999e999", "+1e0e0", "+1.2.3"] {
            assert_eq!(
                OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes()),
                OwnedValue::Null,
                "{text}"
            );
        }
        // A bare trailing dot is the lossy fallback in both spellings (jq
        // prints `5` for `[5.]` and `[+5.]` alike).
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"+5."),
            OwnedValue::from_number_bytes::<JqSemantics>(b"5.")
        );
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"+5.").to_json(),
            "5"
        );
        // Not decNumber's words: the lossy fallback, as before.
        for text in ["nanx", "inf1", "infinity1", "+", "+-1", "nope"] {
            assert_eq!(
                OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes()),
                OwnedValue::Null,
                "{text}"
            );
        }
    }

    /// #3222: `number_span_decodes` is the index's test for "this nested
    /// span is a number", and a span it refuses becomes an `Error` the
    /// readers raise. It must refuse exactly what the funnel reads as
    /// `null`, in both modes: refusing more would raise on a number jq
    /// reads, refusing less would leave a `null` the funnel still makes up.
    /// Every span over the greedy class `[0-9.eE+-]` up to six bytes (the
    /// shapes `nested_number_span` can capture), the decNumber words, and
    /// 18+-digit spans (jq mode's own decimal reader, #2936).
    #[test]
    fn number_span_decodes_agrees_with_from_number_bytes_3222() {
        fn check(text: &[u8]) {
            let decodes = crate::json::validate::number_span_decodes(text);
            for (mode, value) in [
                ("jq", OwnedValue::from_number_bytes::<JqSemantics>(text)),
                ("yq", OwnedValue::from_number_bytes::<YqSemantics>(text)),
            ] {
                assert_eq!(
                    decodes,
                    value != OwnedValue::Null,
                    "{mode} {:?}",
                    String::from_utf8_lossy(text) // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #3222 sweep's own assertion, only evaluated if the assert's own condition is false (#3222)"
                );
            }
        }
        const CLASS: &[u8] = b"019.eE+-";
        let mut frontier: Vec<Vec<u8>> = vec![Vec::new()];
        for _ in 0..6 {
            let mut next = Vec::with_capacity(frontier.len() * CLASS.len());
            for prefix in &frontier {
                for &b in CLASS {
                    let mut span = prefix.clone();
                    span.push(b);
                    check(&span);
                    next.push(span);
                }
            }
            frontier = next;
        }
        for word in [
            "nan",
            "NaN",
            "-nan",
            "+nan",
            "sNaN0",
            "inf",
            "-Infinity",
            "+inf",
            "nanx",
            "inf1",
        ] {
            check(word.as_bytes());
        }
        let long = "123456789012345678901";
        for tail in ["", ".5", "e5", "e", ".2.3", "e5e5", "."] {
            check(format!("{long}{tail}").as_bytes());
            check(format!("-{long}{tail}").as_bytes());
            check(format!("0.{long}{tail}").as_bytes());
        }
    }

    /// #2877: the input bridge writes a bare non-finite `Float` as the
    /// reindex tokens (the same ones `to_json_for_reindex` uses) and is
    /// otherwise `to_json`: a preserved literal keeps its full spelling with
    /// no length cap, and a finite float takes jq's display form.
    #[test]
    fn test_to_json_input_bridge_keeps_nonfinite_floats_readable_2877() {
        let nan = OwnedValue::Float(f64::NAN).to_json_input_bridge();
        let inf = OwnedValue::Float(f64::INFINITY).to_json_input_bridge();
        let neg = OwnedValue::Float(f64::NEG_INFINITY).to_json_input_bridge();
        assert_eq!(nan, NAN_SENTINEL);
        assert_eq!(inf, INFINITY_SENTINEL);
        assert_eq!(neg, NEG_INFINITY_SENTINEL);
        for token in [&nan, &inf, &neg] {
            let back = read_as_bridge_text::<JqSemantics>(token);
            assert!(
                matches!(back, OwnedValue::Float(_)),
                "{token} must read back as a bare Float, got {back:?}"
            );
        }
        // `to_json` still substitutes for output.
        assert_eq!(OwnedValue::Float(f64::NAN).to_json(), "null");
        assert_eq!(
            OwnedValue::Float(f64::INFINITY).to_json(),
            "1.7976931348623157e+308"
        );
        // Everything finite is `to_json`, uncapped: a 300-digit literal
        // survives where `to_json_for_reindex` would have re-rendered it.
        let long = format!("1{}", "0".repeat(300));
        let value = OwnedValue::array_from(vec![
            OwnedValue::from_number_literal::<JqSemantics>(&long),
            OwnedValue::from_number_literal::<JqSemantics>("1.500"),
            OwnedValue::Int(7),
            OwnedValue::Float(0.5),
            OwnedValue::Null,
        ]);
        assert_eq!(value.to_json_input_bridge(), value.to_json());
        assert!(value.to_json_input_bridge().contains(&long));
        assert_ne!(
            value.to_json_for_reindex::<JqSemantics>().unwrap(),
            value.to_json_input_bridge()
        );
    }

    /// #2438: the document boundary bakes yq's own decimal spelling into a
    /// float that has no source literal left, but only past yq's
    /// scientific-notation threshold -- inside the everyday range the value
    /// stays a bare `Float`, which is what keeps `!!float 2 | tostring`
    /// answering `2` rather than `2.0` (#1090/#1176).
    #[test]
    fn test_from_document_float_records_provenance_only_past_the_threshold() {
        assert_eq!(
            OwnedValue::from_document_float(1e20),
            OwnedValue::from_number_literal::<JqSemantics>("100000000000000000000.0")
        );
        assert_eq!(
            OwnedValue::from_document_float(1e-5),
            OwnedValue::from_number_literal::<JqSemantics>("0.00001")
        );
        // Everyday magnitudes, and non-finite values (which have no decimal
        // spelling at all), stay bare.
        for f in [2.0, 0.5, -1.0, 99999.0, 0.0, f64::NAN, f64::INFINITY] {
            assert!(
                matches!(OwnedValue::from_document_float(f), OwnedValue::Float(_)),
                "expected a bare Float for {f}"
            );
        }
    }

    /// #2902: the bridge writes a bare finite `Float` as the computed-float
    /// token in *both* modes -- no display spelling at all, so the reparse
    /// cannot mistake it for a document literal. This used to pin each
    /// mode's own display threshold here (#2438/#2456), which is exactly
    /// what let `[0.5+0.5] | .[0] | tostring` come back as the literal `1.0`.
    #[test]
    fn test_to_json_for_reindex_writes_a_computed_float_as_the_token_2902() {
        for f in [1e20, 2.0, 1e10, -0.5] {
            let token = crate::json::validate::computed_float_token(f);
            assert_eq!(
                OwnedValue::Float(f)
                    .to_json_for_reindex::<YqSemantics>()
                    .unwrap(),
                token
            );
            assert_eq!(
                OwnedValue::Float(f)
                    .to_json_for_reindex::<JqSemantics>()
                    .unwrap(),
                token
            );
        }
    }

    /// #2902: the invariant the fix rests on -- serialize-and-reparse hands
    /// back the same *representation* it was given, in both modes: a bare
    /// `Float` stays bare (never a `NumberLiteral` carrying the bridge's
    /// spelling), a `NumberLiteral` keeps its text verbatim, and an `Int`
    /// takes its one spelling.
    #[test]
    fn test_reindex_round_trip_keeps_float_and_literal_apart_2902() {
        // Per-value, mirroring the two sibling tests above (token-writing,
        // token-decoding) rather than re-deriving their composition through
        // a hand-rolled `JsonIndex`/`StandardJson::Array` walk:
        // `to_json_for_reindex_at_depth`'s `Array` arm serializes each
        // element independently and `JsonIndex` parses each number span
        // independently too, so wrapping these six values in an array and
        // walking a real index would prove nothing this per-value round
        // trip through the bridge read (`read_as_bridge_text`) doesn't
        // already cover.
        let cases: &[(OwnedValue, &str)] = &[
            (OwnedValue::Float(1.0), "Float(1.0)"),
            (
                OwnedValue::from_number_literal::<YqSemantics>("1.0"),
                "NumberLiteral(Float(1.0), \"1.0\")",
            ),
            // #6275: jq's number model writes a bare `Int` as a computed-integer token and
            // reads it back bare; yq's has no such token, so it comes back as its digits.
            (OwnedValue::Int(1), "Int(1)"),
            (OwnedValue::Float(2e16), "Float(2e16)"),
            (
                OwnedValue::from_number_literal::<YqSemantics>("2e16"),
                "NumberLiteral(Float(2e16), \"2e16\")",
            ),
            (OwnedValue::Float(-0.0), "Float(-0.0)"),
        ];
        for (value, want) in cases {
            for json in [
                value.to_json_for_reindex::<YqSemantics>().unwrap(),
                value.to_json_for_reindex::<JqSemantics>().unwrap(),
            ] {
                let round_tripped = read_as_bridge_text::<YqSemantics>(&json);
                let want = match (value, json.ends_with("e0e1")) {
                    (OwnedValue::Int(n), false) => format!("NumberLiteral(Int({n}), \"{n}\")"),
                    _ => (*want).to_string(),
                };
                assert_eq!(format!("{round_tripped:?}"), want, "{value:?} -> {json}");
            }
        }
    }

    /// #2456: `jq_bare_float_display`'s digit-count threshold
    /// (`decpt <= -4 || decpt > ndigits + 15`), pinned directly against real
    /// jq 1.7.1 (`echo null | jq -cn '1 * <value>'`) across both boundary
    /// crossings and several multi-digit mantissas at each. `1e15`/`1e16`
    /// and `1e-4`/`1e-5` are the exact boundary and its first crossing;
    /// `9.99999999999999e15` (16-digit mantissa, one digit short of rounding
    /// up to `1e16`) pins that the threshold reads the shortest-round-trip
    /// digit count, not the source magnitude alone.
    #[test]
    fn test_jq_float_scientific_threshold_matches_pinned_oracle_2456() {
        for (f, want) in [
            (1e15, "1000000000000000"),
            (1e16, "1e+16"),
            (1e17, "1e+17"),
            (1.5e15, "1500000000000000"),
            (1.5e16, "15000000000000000"),
            (1.5e17, "1.5e+17"),
            (1.23456e17, "123456000000000000"),
            (1.23456e18, "1234560000000000000"),
            (9.99999999999999e15, "9999999999999990"),
            (1e-4, "0.0001"),
            (1e-5, "1e-05"),
            (1e-6, "1e-06"),
            (0.0, "0"),
        ] {
            let expect_scientific = want.contains('e');
            assert_eq!(
                jq_float_is_scientific(f),
                expect_scientific,
                "jq_float_is_scientific for {f:e}"
            );
            assert_eq!(jq_bare_float_display(f), want, "for {f:e}");
            let neg = -f;
            assert_eq!(
                jq_bare_float_display(neg),
                format!("-{want}"),
                "for {neg:e}"
            );
        }
    }

    /// #2542: exact-tie regression coverage for
    /// `correct_shortest_decimal_tiebreak`. Bit patterns are pulled directly
    /// from this issue's own live differential fuzz against `/usr/bin/jq`
    /// 1.7.1 (not hand-picked): each is an `f64` whose exact value sits
    /// precisely halfway between two same-length decimal candidates, where
    /// Rust's `to_string()` rounds away from zero (picking the odd-last-
    /// digit candidate) but real jq rounds to the even-last-digit one
    /// instead.
    #[test]
    fn test_jq_bare_float_display_matches_pinned_oracle_on_exact_decimal_ties_2542() {
        // The issue's own repro: computed (`1.0 * ...`), not a literal
        // spelling, so it goes through `jq_bare_float_display` rather than
        // surviving as a preserved `NumberLiteral`.
        assert_eq!(
            jq_bare_float_display(1.0 * 98617071468694.62),
            "98617071468694.62"
        );

        // A genuine tie where Rust's away-from-zero rounding picks the odd
        // digit and jq picks the even one instead.
        assert_eq!(
            jq_bare_float_display(f64::from_bits(4835468311736399337)),
            "1902377798806906.2"
        );
        // Sign is preserved through the same correction.
        assert_eq!(
            jq_bare_float_display(f64::from_bits(14059807101970956629)),
            "-2144066143752277.2"
        );

        // The *scientific* branch shares the identical bug (both `{f:e}`
        // and `f.to_string()` are `core::num::flt2dec` underneath) --
        // `2.9802322387695313e-8` is one ULP off `2^-25`'s own exact
        // `...3125e-8` midpoint. Real jq prints the even mantissa digit
        // (`...12e-08`); this was left uncorrected until this fix's
        // scientific-branch extension (code review, PR #2629).
        assert_eq!(
            jq_bare_float_display(1.0 * 2.9802322387695313e-8),
            "2.9802322387695312e-08"
        );
    }

    /// #2542 regression guard: a same-length decimal neighbor round-tripping
    /// to the same `f64` does *not* by itself mean a tie. This value's own
    /// shortest representation ends in an odd digit yet is still strictly
    /// *closer* to the exact value than its decremented (even-digit)
    /// neighbor, which also happens to round-trip. A naive "decrement
    /// whenever the round-trip check passes" fix (rejected during this
    /// issue's investigation, after it was found to mis-correct 19 of 200
    /// sampled doubles this way) would corrupt this value; the exact-
    /// midpoint integer arithmetic must leave it untouched.
    #[test]
    fn test_jq_bare_float_display_leaves_near_tie_neighbor_untouched_2542() {
        assert_eq!(
            jq_bare_float_display(f64::from_bits(4577877559773840490)),
            "0.011664173087100067"
        );
    }

    /// #7730: `2^-24` is the exact midpoint of `...062e-08` and `...063e-08`, but the double below
    /// it is half as far away as the one above, so only `...063e-08` reads back, and jq 1.7.1 and
    /// 1.8.2 print it. `2^-25`, the tie #2542 pinned, keeps the even digit: its lower candidate
    /// is close enough. Every power of two and its neighbours up to two ulps either side, in
    /// both signs, print text that reads back as the same double.
    #[test]
    fn test_jq_bare_float_display_reads_back_at_a_power_of_two_7730() {
        let p24 = 2f64.powi(-24);
        assert_eq!(jq_bare_float_display(p24), "5.960464477539063e-08");
        assert_eq!(jq_bare_float_display(-p24), "-5.960464477539063e-08");
        assert_eq!(jq_bare_float_display(p24 / 2.0), "2.9802322387695312e-08");
        let mut checked = 0;
        for exp_bits in 1u64..0x7FF {
            let power = exp_bits << 52;
            for bits in power.saturating_sub(2)..=power + 2 {
                for f in [f64::from_bits(bits), -f64::from_bits(bits)] {
                    if !f.is_finite() || f == 0.0 {
                        continue;
                    }
                    let text = jq_bare_float_display(f);
                    assert_eq!(text.parse::<f64>(), Ok(f), "{f:e} printed {text}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 20_000);
    }

    #[test]
    fn test_format_int_and_write_jq_bare_float() {
        let mut buf = [0u8; 20];
        for n in [
            i64::MIN,
            -100_000,
            -100,
            -10,
            -9,
            -1,
            0,
            1,
            9,
            10,
            99,
            100,
            i64::MAX,
        ] {
            let got = core::str::from_utf8(format_i64_bytes(n, &mut buf)).unwrap();
            assert_eq!(got, n.to_string(), "i64 {n}");
        }
        for n in [0u64, 1, 9, 10, 99, 100, 9999, u64::MAX] {
            let got = core::str::from_utf8(format_u64_bytes(n, &mut buf)).unwrap();
            assert_eq!(got, n.to_string(), "u64 {n}");
        }
        for f in [
            0.0,
            -0.0,
            1.0,
            -1.0,
            core::f64::consts::PI,
            0.0001,
            -0.0001,
            0.00001,
            1e15,
            1e16,
            1e100,
            -1e-100,
            1.0 * 98617071468694.62,
            1.0 * 2.9802322387695313e-8,
        ] {
            let mut streamed = String::new();
            write_jq_bare_float(&mut streamed, f).unwrap();
            assert_eq!(streamed, jq_bare_float_display(f), "f={f:e}");
        }
    }

    /// #7730: the gap test itself, at the two ties next to the boundary (`q` and `e` of `2^-24`
    /// and `2^-25`), and `None` where a power does not fit.
    #[test]
    fn test_lower_tie_candidate_round_trips_7730() {
        assert_eq!(lower_tie_candidate_round_trips(-76, -23), Some(false));
        assert_eq!(lower_tie_candidate_round_trips(-77, -24), Some(true));
        assert_eq!(lower_tie_candidate_round_trips(0, 400), None);
    }

    /// #4915: the `5^k | 2n - 1` prefilter only skips the exact-midpoint check where no tie is
    /// possible, so the correction answers exactly what the unfiltered check does -- over the
    /// non-scientific and scientific spellings, genuine ties included.
    #[test]
    fn test_tiebreak_shortcut_agrees_with_the_exact_check_4915() {
        #[allow(clippy::many_single_char_names)] // the notation of `correct_shortest_decimal_tiebreak`, copied unfiltered
        fn reference(f: f64, s: String, extra_exp10: i64) -> String {
            let Some(&last_byte) = s.as_bytes().last() else {
                return s;
            };
            if !last_byte.is_ascii_digit() || (last_byte - b'0').is_multiple_of(2) {
                return s;
            }
            let (_, magnitude) = strip_leading_sign(&s);
            let (int_part, frac_part) = magnitude.split_once('.').unwrap_or((magnitude, ""));
            let Some(n) = int_part
                .bytes()
                .chain(frac_part.bytes())
                .try_fold(0u128, |acc, b| {
                    acc.checked_mul(10)?.checked_add(u128::from(b - b'0'))
                })
            else {
                return s;
            };
            let q = extra_exp10 - frac_part.len() as i64;
            let bits = f.to_bits() & 0x7FFF_FFFF_FFFF_FFFF;
            let exp_bits = (bits >> 52) & 0x7FF;
            if exp_bits == 0 {
                return s;
            }
            let m = u128::from((bits & 0xF_FFFF_FFFF_FFFF) | (1u64 << 52));
            let e = i64::try_from(exp_bits).unwrap() - 1023 - 52;
            match is_exact_midpoint(m, e, q, n) {
                Some(true) => {
                    let mut corrected = s.clone().into_bytes();
                    *corrected.last_mut().unwrap() = last_byte - 1;
                    let corrected = String::from_utf8(corrected).unwrap();
                    // #7730: by parsing, where the function under test reasons about the gaps.
                    let reads_back = format!("{corrected}e{extra_exp10}").parse::<f64>() == Ok(f);
                    if reads_back {
                        corrected
                    } else {
                        s
                    }
                }
                _ => s,
            }
        }
        let mut values: Vec<f64> = Vec::new();
        for k in 0..200 {
            let k = f64::from(k);
            values.push(k + 0.5);
            values.push(k / 8.0);
            values.push(k * 1e-3 + 0.0005);
            values.push((2.0f64).powi(k as i32 - 60) * 3.0);
            // #7730: powers of two, `2^-24` among them.
            values.push((2.0f64).powi(k as i32 - 100));
        }
        let mut state = 0xD1B5_4A32_D192_ED03_u64;
        for _ in 0..30_000 {
            state = state
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let f = f64::from_bits(state);
            if f.is_finite() {
                values.push(f);
            }
            values.push(((state >> 40) as f64) / 10f64.powi(((state >> 8) % 10) as i32));
        }
        let mut ties = 0;
        for f in values {
            if !f.is_finite() {
                continue;
            }
            let plain = f.to_string();
            let fast = correct_shortest_decimal_tiebreak(f, plain.clone(), 0);
            let slow = reference(f, plain.clone(), 0);
            assert_eq!(fast, slow, "{f:e}");
            ties += usize::from(fast != plain);
            let sci = format!("{f:e}");
            if let Some((mantissa, exp)) = sci.split_once('e') {
                let exp: i64 = exp.parse().unwrap();
                assert_eq!(
                    correct_shortest_decimal_tiebreak(f, mantissa.to_string(), exp),
                    reference(f, mantissa.to_string(), exp),
                    "{f:e}"
                );
            }
        }
        assert!(
            ties > 0,
            "the sample must contain genuine ties to mean anything"
        );
    }

    /// #2542: `correct_shortest_decimal_tiebreak`'s three early bail-outs
    /// (empty `s`, an `n` too wide for `u128`, and a subnormal `f`) are all
    /// unreachable from its one real call site in `jq_bare_float_display` --
    /// `f.to_string()` never returns an empty string, the digit string it
    /// produces always parses back as `u128` (its own shortest round-trip
    /// length is far below `u128::MAX`'s ~39 digits), and the caller only
    /// ever reaches this function on the non-scientific branch, whose own
    /// threshold keeps `f` far above the subnormal range. Called directly
    /// here (bypassing those real-world guarantees on purpose) so the
    /// defensive branches are covered as the safety net they are, not left
    /// as dead code.
    #[test]
    fn test_correct_shortest_decimal_tiebreak_defensive_bailouts_2542() {
        // Empty `s`: nothing to look at, return it unchanged.
        assert_eq!(correct_shortest_decimal_tiebreak(1.0, String::new(), 0), "");

        // `n` too wide for `u128` (`u128::MAX` is a 39-digit number; this is
        // 60), ending in an odd digit so it reaches the parse attempt at all.
        let too_wide = "9".repeat(59) + "1";
        assert_eq!(
            correct_shortest_decimal_tiebreak(1.0, too_wide.clone(), 0),
            too_wide
        );

        // Subnormal `f` (exponent field all-zero) with a hand-built odd-
        // ending digit string -- `correct_shortest_decimal_tiebreak` never
        // inspects whether `s` actually spells `f`'s own value before this
        // check, so any odd-ending string reaches the subnormal bail-out.
        let subnormal = f64::from_bits(1); // smallest positive subnormal
        assert_eq!(
            correct_shortest_decimal_tiebreak(subnormal, "1.1".to_string(), 0),
            "1.1"
        );
    }

    /// #2542: `is_exact_midpoint` directly, at the (m, e, q, n) level --
    /// `m`/`e` derived by hand from `f64::from_bits(4835468311736399337)`
    /// (`1902377798806906.2`, one of this issue's confirmed exact ties) so
    /// the true/false branches are pinned independently of the string
    /// parsing `correct_shortest_decimal_tiebreak` wraps around this.
    #[test]
    fn test_is_exact_midpoint_true_and_false_2542() {
        // `n` is Rust's actual (odd-ending, away-from-zero) digit string
        // `19023777988069063` -- i.e. `1902377798806906.3`, the candidate
        // `correct_shortest_decimal_tiebreak` decrements to jq's
        // `1902377798806906.2` -- not the already-corrected even answer.
        // `q = -1` matches a plain decimal spelling with 1 fractional digit
        // (`extra_exp10 = 0`, `k = 1`).
        let (m, e, q, n) = (
            7_609_511_195_227_625u128,
            -2i64,
            -1i64,
            19_023_777_988_069_063u128,
        );
        assert_eq!(is_exact_midpoint(m, e, q, n), Some(true));
        // One further from the midpoint in either direction is no longer tied.
        assert_eq!(is_exact_midpoint(m, e, q, n + 1), Some(false));
        assert_eq!(is_exact_midpoint(m, e, q, n - 1), Some(false));
    }

    /// #2542: `is_exact_midpoint` covers the scientific-mantissa shape too
    /// (`extra_exp10 != 0`), not just the plain-decimal one above -- this is
    /// exactly the shape [`jq_bare_float_display`]'s scientific branch and
    /// [`crate::yaml::format_float_yq_with`]'s scientific branch both feed
    /// it. Derived from `f = 2.9802322387695313e-8` (`2^-25`, one bit off
    /// `2^-25`'s exact `...3125e-8` midpoint) -- live-confirmed against
    /// `/usr/bin/jq` 1.7.1 (`1.0 * 2.9802322387695313e-8` prints
    /// `2.9802322387695312e-08`, the even mantissa digit) and against
    /// `jq_bare_float_display` itself in
    /// `test_jq_bare_float_display_matches_pinned_oracle_on_exact_decimal_ties_2542`.
    #[test]
    #[allow(clippy::many_single_char_names)] // `f`/`m`/`e` match is_exact_midpoint's own notation
    fn test_is_exact_midpoint_scientific_mantissa_shape_2542() {
        let f = 2.9802322387695313e-8_f64;
        let bits = f.to_bits();
        let m = u128::from((bits & 0xF_FFFF_FFFF_FFFF) | (1u64 << 52));
        let e = i64::try_from((bits >> 52) & 0x7FF).unwrap() - 1023 - 52;
        // Mantissa "2.9802322387695313" (17 sig figs, 16 fractional digits),
        // scientific exponent -8: `q = extra_exp10 - k = -8 - 16 = -24`.
        let (q, n) = (-24i64, 29_802_322_387_695_313u128);
        assert_eq!(is_exact_midpoint(m, e, q, n), Some(true));
        assert_eq!(is_exact_midpoint(m, e, q, n + 1), Some(false));
    }

    /// #2542: every `checked_*` fallback in `is_exact_midpoint` returns
    /// `None` (never panics, never guesses) once an intermediate product
    /// can't fit `u128` -- exercised directly here since none of these
    /// magnitudes arise from any real caller's own domain (no caller passes
    /// `q`/`e` this large in practice).
    #[test]
    fn test_is_exact_midpoint_overflow_is_none_not_a_panic_2542() {
        // `5u128.checked_pow(-q)` overflows once `-q` exceeds ~55.
        assert_eq!(is_exact_midpoint(1, 0, -100, 1), None);
        // `2u128.checked_pow(exp2)` overflows for a large positive `exp2`.
        assert_eq!(is_exact_midpoint(1, 200, 0, 1), None);
        // ...and for a large negative `exp2` (the `-exp2` branch).
        assert_eq!(is_exact_midpoint(1, -1000, 0, 1), None);
    }

    #[test]
    fn test_to_json_for_reindex_preserves_nan() {
        // NaN has no natural JSON-number spelling, so `to_json_for_reindex`
        // must emit the reserved sentinel instead of falling back to
        // `to_json`'s "null" substitution (#472).
        assert_eq!(
            OwnedValue::Float(f64::NAN)
                .to_json_for_reindex::<JqSemantics>()
                .unwrap(),
            NAN_SENTINEL
        );
        let lit = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into());
        assert_eq!(
            lit.to_json_for_reindex::<JqSemantics>().unwrap(),
            NAN_SENTINEL
        );
    }

    /// #1083/#1087: the infinity sentinel must be as collision-safe as
    /// `NAN_SENTINEL` already is -- unparseable as an ordinary number, so it
    /// can never be mistaken for a *valid* document literal, yet still
    /// recoverable via [`is_infinity_sentinel`] once reparsed as bridge
    /// text. A document spelling it is a malformed number, not the sentinel
    /// (#3034): provenance, not spelling, decides.
    #[test]
    fn test_infinity_sentinel_is_unparseable_but_recoverable_1087() {
        assert!(INFINITY_SENTINEL.parse::<f64>().is_err());
        assert!(INFINITY_SENTINEL.parse::<i64>().is_err());
        assert!(NEG_INFINITY_SENTINEL.parse::<f64>().is_err());
        assert!(NEG_INFINITY_SENTINEL.parse::<i64>().is_err());

        assert_eq!(
            is_infinity_sentinel(INFINITY_SENTINEL.as_bytes()),
            Some(false)
        );
        assert_eq!(
            is_infinity_sentinel(NEG_INFINITY_SENTINEL.as_bytes()),
            Some(true)
        );
        assert_eq!(is_infinity_sentinel(b"1e400"), None);
        assert_eq!(is_infinity_sentinel(NAN_SENTINEL.as_bytes()), None);

        // Round-trips correctly when read back as bridge text.
        assert_eq!(
            read_as_bridge_text::<JqSemantics>(INFINITY_SENTINEL),
            OwnedValue::Float(f64::INFINITY)
        );
        assert_eq!(
            read_as_bridge_text::<JqSemantics>(NEG_INFINITY_SENTINEL),
            OwnedValue::Float(f64::NEG_INFINITY)
        );

        // A genuine document literal spelled coincidentally like the *old*
        // (pre-#1083/#1087) sentinel no longer collides with anything --
        // it round-trips as an ordinary overflow literal now.
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(b"1e999"),
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e999".into())
        );
    }

    /// #939: an infinite `NumberLiteral` backed by real document text (any
    /// magnitude-overflow literal, e.g. `123e400`) is already guaranteed to
    /// reparse to this exact value - reusing it avoids the disconnected
    /// `1e999`/`-1e999` sentinel leaking into a downstream preview (#930's
    /// `format_overflow_literal_mantissa` can then reformat the *real* text
    /// instead of the sentinel's).
    #[test]
    fn test_to_json_for_reindex_reuses_overflow_literal_text() {
        let lit = OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "123e400".into());
        assert_eq!(lit.to_json_for_reindex::<JqSemantics>().unwrap(), "123e400");

        let lit = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-1e400".into());
        assert_eq!(lit.to_json_for_reindex::<JqSemantics>().unwrap(), "-1e400");
    }

    /// The internal bridge must not replace a long overflow literal with a
    /// different spelling before the next filter sees it (#3025).
    #[test]
    fn test_to_json_for_reindex_keeps_long_overflow_literal() {
        let huge_literal = format!("{}e400", "9".repeat(300));
        let lit = OwnedValue::NumberLiteral(
            NumberRepr::Float(f64::INFINITY),
            huge_literal.clone().into(),
        );
        assert_eq!(
            lit.to_json_for_reindex::<JqSemantics>().unwrap(),
            huge_literal
        );
        assert_eq!(
            lit.to_json_for_reindex::<YqSemantics>().unwrap(),
            huge_literal
        );
    }

    /// Preserve finite source text even at #1211's pathological length.
    #[test]
    fn test_to_json_for_reindex_keeps_long_finite_literal() {
        let huge_zero_literal = format!("0.{}e-400", "0".repeat(200_000));
        let lit =
            OwnedValue::NumberLiteral(NumberRepr::Float(0.0), huge_zero_literal.clone().into());
        assert_eq!(
            lit.to_json_for_reindex::<JqSemantics>().unwrap(),
            huge_zero_literal
        );
        assert_eq!(
            lit.to_json_for_reindex::<YqSemantics>().unwrap(),
            huge_zero_literal
        );
    }

    #[test]
    fn test_number_literal_number_str_matches_to_json() {
        let lit = OwnedValue::from_number_literal::<JqSemantics>("1e100");
        assert_eq!(lit.number_str().as_deref(), Some("1E+100"));
        assert_eq!(OwnedValue::Null.number_str(), None);

        // Plain Int/Float variants (not just NumberLiteral) also produce a
        // number_str, via Display rather than format_number_jq_compat.
        assert_eq!(OwnedValue::Int(7).number_str().as_deref(), Some("7"));
        assert_eq!(OwnedValue::Float(2.5).number_str().as_deref(), Some("2.5"));
    }

    /// #7468: a negative zero spelled with extra zeros keeps its sign in the text, as every
    /// other spelled integer keeps its value (`-007` is `-7`).
    #[test]
    fn number_str_keeps_the_sign_of_a_spelled_negative_zero_7468() {
        for (literal, text) in [
            ("-0", "-0"),
            ("-00", "-0"),
            ("-0000", "-0"),
            ("-007", "-7"),
            ("00", "0"),
            ("+00", "0"),
        ] {
            let value = OwnedValue::from_number_literal::<JqSemantics>(literal);
            assert_eq!(value.number_str().as_deref(), Some(text), "{literal}");
        }
    }

    #[test]
    fn test_from_number_literal_boxed_falls_back_to_null_for_unparseable_text() {
        // Callers gate on `is_valid_number` before reaching this (#966), but
        // it's defensive: neither an i64 nor f64 parse succeeding falls back
        // to `Null` (matching every other decode-failure path in this
        // codebase) rather than panicking or silently producing `0`.
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("not-a-number"),
            OwnedValue::Null
        );
    }

    #[test]
    fn test_into_plain_number_drops_the_literal() {
        // Once a value is treated as a fresh computed number (what every
        // arithmetic operator does before matching), the literal is gone and
        // formatting falls back to plain Int/Float Display -- matching jq,
        // where only untouched values keep their original spelling.
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("1e100").into_plain_number(),
            OwnedValue::Float(1e100)
        );
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>("42").into_plain_number(),
            OwnedValue::Int(42)
        );
        // No-op for every other variant.
        assert_eq!(
            OwnedValue::Bool(true).into_plain_number(),
            OwnedValue::Bool(true)
        );
        assert_eq!(
            OwnedValue::String("x".into()).into_plain_number(),
            OwnedValue::String("x".into())
        );
    }

    #[test]
    fn test_format_number_jq_compat_matches_jq_1_7_1() {
        // Pinned against jq-1.7.1 -- the exact cases from #387's repro.
        assert_eq!(format_number_jq_compat(b"1e100"), "1E+100");
        assert_eq!(format_number_jq_compat(b"1.0"), "1.0");
        assert_eq!(format_number_jq_compat(b"-0.0"), "-0.0");
        assert_eq!(format_number_jq_compat(b"1e-7"), "1E-7");
        assert_eq!(format_number_jq_compat(b"42"), "42");
        // e0/e-0 drop the exponent entirely.
        assert_eq!(format_number_jq_compat(b"5.5e0"), "5.5");
        // Negative exponents within [-5, -1] expand to decimal.
        assert_eq!(format_number_jq_compat(b"1e-3"), "0.001");
    }

    /// #1224: only reachable via a directly-constructed `NumberLiteral`
    /// (see the function's own doc comment) -- `is_valid_number`'s gate
    /// never lets this spelling through document/query input, so there's
    /// no CLI repro, only this unit-level one. Oracle-verified via jq's
    /// own lenient reader (`echo 007 | jq .` -> `7`, `echo +007 | jq .` ->
    /// `7`, `echo 007.5 | jq .` -> `7.5`, `echo -007 | jq .` -> `-7`,
    /// `echo -000 | jq .` -> `-0`) -- confirms the *target* canonical
    /// spelling, not just that the old verbatim-echo was wrong.
    #[test]
    fn test_format_number_jq_compat_plain_integer_strips_leading_zero_and_plus() {
        assert_eq!(format_number_jq_compat(b"007"), "7");
        assert_eq!(format_number_jq_compat(b"+007"), "7");
        assert_eq!(format_number_jq_compat(b"+7"), "7");
        assert_eq!(format_number_jq_compat(b"-007"), "-7");
        // All-zero digits collapse to a single canonical "0" -- but the
        // sign survives even then (real jq's own negative-zero rule).
        assert_eq!(format_number_jq_compat(b"000"), "0");
        assert_eq!(format_number_jq_compat(b"-000"), "-0");
        // Already-canonical spellings are unaffected.
        assert_eq!(format_number_jq_compat(b"0"), "0");
        assert_eq!(format_number_jq_compat(b"-0"), "-0");
        assert_eq!(format_number_jq_compat(b"7"), "7");
    }

    /// Same rule, plain-decimal branch -- only the integer part loses a
    /// digit; trailing zeros in the fractional part are untouched.
    /// Oracle-verified (`echo -007.500 | jq .` -> `-7.500`).
    #[test]
    fn test_format_number_jq_compat_plain_decimal_strips_leading_zero_and_plus() {
        assert_eq!(format_number_jq_compat(b"007.5"), "7.5");
        assert_eq!(format_number_jq_compat(b"+1.5"), "1.5");
        assert_eq!(format_number_jq_compat(b"-007.500"), "-7.500");
        assert_eq!(format_number_jq_compat(b"000.000"), "0.000");
        assert_eq!(format_number_jq_compat(b"-000.0"), "-0.0");
        // Already-canonical spellings, including #1171's own leading-dot
        // case, are unaffected -- the same helper now covers both.
        assert_eq!(format_number_jq_compat(b"0.10"), "0.10");
        assert_eq!(format_number_jq_compat(b".500"), "0.500");
        assert_eq!(format_number_jq_compat(b"-.500"), "-0.500");
    }

    #[test]
    fn test_format_number_jq_compat_invalid_utf8_falls_back_to_lossy() {
        // Not a real document number (the parser only ever hands this valid
        // UTF-8), but the function is `pub` and takes raw bytes, so it must
        // not panic on garbage.
        let raw = &[0xFF, 0xFE][..];
        assert_eq!(
            format_number_jq_compat(raw),
            String::from_utf8_lossy(raw).into_owned()
        );
    }

    #[test]
    fn test_format_number_jq_compat_unparseable_exponent_falls_back_to_raw() {
        // "1e" contains 'e' but has no exponent digits, so it fails the f64
        // parse and falls back to echoing the input unchanged.
        assert_eq!(format_number_jq_compat(b"1e"), "1e");
    }

    #[test]
    fn test_format_number_jq_compat_e0_integer_drops_exponent() {
        // e0 eliminates the exponent; when the result is a whole number it
        // takes the integer-formatting branch rather than float Display.
        assert_eq!(format_number_jq_compat(b"5e0"), "5");
        // #1207 review: this branch's own `is_sign_negative()` arm is only
        // reachable via a genuinely negative *nonzero* integer literal now
        // that `value == 0.0` (including `-0.0`) is intercepted earlier by
        // `format_near_zero_literal` -- no existing test exercised that arm
        // through its real case rather than incidentally through `-0e0`.
        assert_eq!(format_number_jq_compat(b"-5e0"), "-5");
    }

    /// #1264: an `exp == 0` literal outside the small-integer fast path
    /// above (a fractional mantissa, or an integer whose magnitude is `>=
    /// 1e15`) used to fall back to `format!("{value}")` -- plain `f64`
    /// `Display` -- silently losing precision beyond `f64`'s own
    /// round-trip guarantee instead of preserving the literal's exact
    /// source digits the way every other case in this function does.
    /// Oracle-verified against jq 1.7.1.
    #[test]
    fn test_format_number_jq_compat_e0_fractional_and_large_integer_preserve_precision_1264() {
        // Fractional mantissa: a trailing zero used to get silently dropped
        // (f64 Display trims it).
        assert_eq!(format_number_jq_compat(b"-807.77317590e0"), "-807.77317590");
        // Fractional mantissa past f64's ~17-significant-digit round-trip
        // guarantee: used to round to the nearest representable f64 instead
        // of echoing the literal's own digits.
        assert_eq!(
            format_number_jq_compat(b"-824118596092576.85097746e0"),
            "-824118596092576.85097746"
        );
        // Integer magnitude >= 1e15 (the small-integer fast path's own
        // cutoff): used to fall to the same lossy f64 Display, rounding to
        // the nearest representable value instead of the literal's exact
        // digits.
        assert_eq!(
            format_number_jq_compat(b"99999999999999999e0"),
            "99999999999999999"
        );
        assert_eq!(
            format_number_jq_compat(b"12345678901234567e0"),
            "12345678901234567"
        );
        // `e-0`/`E0`/`E-0` spellings all parse to the identical `exp == 0`,
        // exercised through the same removed fast path.
        assert_eq!(format_number_jq_compat(b"999.99e-0"), "999.99");
        assert_eq!(format_number_jq_compat(b"1.5E0"), "1.5");
    }

    /// #1008 code review: this was pinned to `"0"`, but real jq keeps the
    /// exponent for a zero mantissa (verified against the pinned oracle:
    /// `echo '{"a": 0e10}' | jq '.a'` -> `0E+10`) -- the old assertion
    /// matched a bug (the scientific-notation branch's `value == 0.0` early
    /// return dropped both sign and exponent for any zero-mantissa literal,
    /// found while fixing that same branch's separate `-0.0` sign loss).
    #[test]
    fn test_format_number_jq_compat_zero_with_positive_exponent() {
        assert_eq!(format_number_jq_compat(b"0e10"), "0E+10");
    }

    #[test]
    fn test_format_number_jq_compat_non_integer_mantissa() {
        // Docstring example: `12e2` -> `1.2E+3`. Exercises the mantissa's
        // shortest-round-tripping-precision loop (the integer fast path
        // covers only whole-number mantissas like `1`).
        assert_eq!(format_number_jq_compat(b"12e2"), "1.2E+3");
    }

    /// #1226: this test previously asserted `"1"`/`"-1"`, pinning the old
    /// value-based `format_decimal_jq`'s output -- but real jq actually
    /// keeps the mantissa's own trailing zeros here (`100e-2` -> `1.00`,
    /// oracle-verified), since `100e-2` and `1e0` parse to the identical
    /// `f64` and only the literal's own text distinguishes them. The old
    /// assertion was itself wrong, not just superseded.
    #[test]
    fn test_format_number_jq_compat_negative_exponent_preserves_mantissa_trailing_zeros_1226() {
        assert_eq!(format_number_jq_compat(b"100e-2"), "1.00");
        assert_eq!(format_number_jq_compat(b"-100e-2"), "-1.00");
    }

    /// #930: a literal whose magnitude overflows f64 (e.g. `1e400`) used to
    /// route into the finite path's `log10`/`pow` renormalization, producing
    /// garbage (`"NaNE+2147483647"`) since that path needs a finite value to
    /// renormalize. Every case here is oracle-verified against real jq
    /// 1.7.1's `describe()`-equivalent value preview (`try (. + "s") catch
    /// .` on the given literal as JSON input, which reaches the value
    /// through `keys`/`.[]`-style operations that don't lose `NumberLiteral`
    /// status the way arithmetic does).
    #[test]
    fn test_format_number_jq_compat_overflow_literal_matches_jq_1_7_1() {
        assert_eq!(format_number_jq_compat(b"1e400"), "1E+400");
        assert_eq!(format_number_jq_compat(b"-1e400"), "-1E+400");
        assert_eq!(format_number_jq_compat(b"123e400"), "1.23E+402");
        assert_eq!(format_number_jq_compat(b"12.34e400"), "1.234E+401");
        assert_eq!(format_number_jq_compat(b"0.5e400"), "5E+399");
        assert_eq!(format_number_jq_compat(b"100e400"), "1.00E+402");
        assert_eq!(format_number_jq_compat(b"9.999e400"), "9.999E+400");
        assert_eq!(format_number_jq_compat(b"1E400"), "1E+400");
    }

    /// #930 review: a leading-dot mantissa (`.5e400`, no digit before the
    /// decimal point) has an *empty* integer part, which `int_part == "0"`
    /// alone doesn't catch - the first version of this fix took the
    /// `else` (mantissa >= 1) branch instead and panicked slicing
    /// `&int_part[..1]` on an empty string. Oracle-verified: real jq treats
    /// this identically to an explicit `0.5e400`.
    #[test]
    fn test_format_number_jq_compat_overflow_leading_dot_mantissa() {
        assert_eq!(format_number_jq_compat(b".5e400"), "5E+399");
        assert_eq!(format_number_jq_compat(b"-.5e400"), "-5E+399");
    }

    /// #930 review: jq's own literal-preservation only holds up to an
    /// exponent magnitude just under 1,000,000,000 (decNumber's limit) -
    /// beyond that, real jq falls back to `DBL_MAX` text, same as a
    /// *computed* infinity (`infinite`). The first version of this fix had
    /// no such ceiling, and separately parsed the exponent digits as `i32`
    /// with a silent `unwrap_or(0)` fallback - so an exponent that
    /// overflowed even that narrower range produced a flatly wrong `"1E+0"`
    /// instead of anything resembling the real magnitude.
    #[test]
    fn test_format_number_jq_compat_overflow_exponent_ceiling_matches_jq_1_7_1() {
        // Just at the boundary: still literal-preserving text.
        assert_eq!(format_number_jq_compat(b"1e999999999"), "1E+999999999");
        assert_eq!(format_number_jq_compat(b"9e999999999"), "9E+999999999");
        // One past the boundary: DBL_MAX text instead.
        assert_eq!(
            format_number_jq_compat(b"1e1000000000"),
            "1.7976931348623157e+308"
        );
        assert_eq!(
            format_number_jq_compat(b"-1e1000000000"),
            "-1.7976931348623157e+308"
        );
        // An exponent digit string past i64's own range: still DBL_MAX
        // text, not a garbage or silently-wrong value.
        assert_eq!(
            format_number_jq_compat(b"1e99999999999999999999"),
            "1.7976931348623157e+308"
        );
    }

    /// #930 review: the exponent-parsing fallback used to reuse
    /// `format_number_jq_compat`'s own `i32`-typed `exp`, which silently
    /// zeroed via `unwrap_or(0)` for any exponent digit string past
    /// `i32::MAX` (~10 digits) - producing `"1E+0"` for a value that's
    /// actually astronomically large, well before the real ceiling above
    /// even comes into play. `format_overflow_literal_mantissa` now
    /// re-parses the exponent text itself at wide (`i128` as of #1270,
    /// originally `i64`) precision instead.
    #[test]
    fn test_format_number_jq_compat_overflow_exponent_past_i32_matches_jq_1_7_1() {
        assert_eq!(
            format_number_jq_compat(b"1e2147483648"),
            "1.7976931348623157e+308"
        );
    }

    /// #930: a no-exponent overflow literal (e.g. a 400-digit plain integer)
    /// takes the function's pre-existing "no exponent -> output as-is" early
    /// return (before `value.parse()` is ever consulted), so it was already
    /// correct - jq itself doesn't reformat these into scientific notation
    /// either, it just echoes the digits (oracle-verified).
    #[test]
    fn test_format_number_jq_compat_overflow_no_exponent_is_unaffected() {
        let digits = "9".repeat(400);
        assert_eq!(format_number_jq_compat(digits.as_bytes()), digits);
    }

    /// #1099: the symmetric *underflow* case (a literal whose magnitude
    /// underflows `f64` to exactly `0.0`, e.g. `1e-400`) used to lose the
    /// mantissa entirely (`0E-400` instead of `1E-400`) -- `value == 0.0`
    /// can't tell a genuinely-zero-mantissa literal apart from a nonzero
    /// one that simply underflowed. In-process counterpart to
    /// `jq_cli_tests.rs`'s CLI-level coverage of the same cases: those
    /// spawn a subprocess and so are invisible to `cargo llvm-cov`, which
    /// only instruments the test binary itself.
    #[test]
    fn test_format_number_jq_compat_underflow_preserves_mantissa_1099() {
        assert_eq!(format_number_jq_compat(b"1e-400"), "1E-400");
        assert_eq!(format_number_jq_compat(b"-1e-400"), "-1E-400");
        assert_eq!(format_number_jq_compat(b"12.34e-400"), "1.234E-399");
        assert_eq!(format_number_jq_compat(b"0.5e-400"), "5E-401");
        assert_eq!(format_number_jq_compat(b"100.5e-400"), "1.005E-398");
    }

    /// #1178: a genuinely-all-zero mantissa still shifts its printed
    /// exponent by the fractional-zero-digit count, the same normalization
    /// #1099's nonzero-mantissa case above already gets -- #1099's own
    /// `test_format_number_jq_compat_underflow_beyond_i32_exponent_range_1099`
    /// zero-mantissa case (`0e-2147483649`) only covers a no-fraction
    /// spelling (shift 0), which is why this gap wasn't caught there.
    /// In-process counterpart to `jq_cli_tests.rs`'s CLI-level `_1178`
    /// tests, for the same `cargo llvm-cov` visibility reason as #1099's
    /// own in-process test above.
    #[test]
    fn test_format_number_jq_compat_zero_mantissa_shifts_by_fraction_length_1178() {
        assert_eq!(format_number_jq_compat(b"0.000e-400"), "0E-403");
        assert_eq!(format_number_jq_compat(b"0.0e400"), "0E+399");
        assert_eq!(format_number_jq_compat(b"0.00e-400"), "0E-402");
        assert_eq!(format_number_jq_compat(b"-0.00e-400"), "-0E-402");
        // No-fraction spelling still has shift 0 -- unaffected regression
        // guard alongside #1099's existing one.
        assert_eq!(format_number_jq_compat(b"0e-400"), "0E-400");
    }

    /// #1099 code review: the exponent digit string was parsed at `i32`
    /// width for `format_number_jq_compat`'s own notation dispatch (at the
    /// time, an `exp == 0` / `(-5..0)` fast path, since removed by #1264 --
    /// today's equivalent is `parse_literal_exponent`'s use inside
    /// `normalize_extreme_literal_mantissa`'s shift math), and an
    /// out-of-`i32`-range exponent silently became `0` via `.unwrap_or(0)`
    /// -- misrouting into whichever "written exponent is exactly zero" path
    /// existed at the time, before the mantissa-preserving logic above ever
    /// ran. Widening that parse to `i64` (`parse_literal_exponent`) fixes it
    /// for any realistic exponent, a fix this test still guards regardless
    /// of which branch structure carries it.
    #[test]
    fn test_format_number_jq_compat_underflow_beyond_i32_exponent_range_1099() {
        // One exponent digit past i32::MIN (-2147483648) -- used to
        // silently dispatch through `exp == 0` and print bare `0`, losing
        // sign, mantissa, and exponent entirely.
        // Past decNumber's floor jq prints zero at the floor (#5508), keeping
        // the sign: what this guards is that the literal does not collapse
        // to the bare `0` the i32 `unwrap_or(0)` used to produce.
        assert_eq!(format_number_jq_compat(b"1e-2147483649"), "0E-1147483646");
        assert_eq!(format_number_jq_compat(b"-1e-2147483649"), "-0E-1147483646");
        // Right at the old i32 boundary -- must stay correct too, not just
        // the one-past case.
        assert_eq!(format_number_jq_compat(b"1e-2147483648"), "0E-1147483646");
        // Same bug, zero-mantissa side: a genuinely-zero mantissa at an
        // out-of-i32-range exponent also mis-dispatched through `exp == 0`.
        assert_eq!(format_number_jq_compat(b"0e-2147483649"), "0E-1147483646");
    }

    /// #1099: an exponent digit string beyond `i64`'s own range (but still
    /// within `i128`'s, ~38 digits) is parsed exactly, not through the old
    /// `i64`-width `parse_literal_exponent` (#1270 widened it to `i128`). It
    /// is far below decNumber's floor, so jq prints zero there (#5508,
    /// captured from jq 1.7.1).
    #[test]
    fn test_format_number_jq_compat_underflow_exponent_beyond_i64_range_1099() {
        assert_eq!(
            format_number_jq_compat(b"1e-99999999999999999999"),
            "0E-1147483646"
        );
    }

    /// #1270/#1273: `parse_literal_exponent`'s own saturating fallback -- an
    /// exponent digit string that overflows even `i128` saturates internally
    /// rather than erroring. #1273 stopped `format_near_zero_literal`
    /// displaying the fixed sentinel as the literal's exponent; since #5508
    /// every such underflow lands on decNumber's floor like any other, which
    /// is also what jq 1.7.1 prints (captured), so the 45 nines and the
    /// mantissa's shape no longer reach the output.
    #[test]
    fn test_format_number_jq_compat_underflow_exponent_beyond_i128_range_1270() {
        let huge_exponent = "9".repeat(45); // comfortably past i128::MIN's ~38 digits
        assert_eq!(
            format_number_jq_compat(format!("1e-{huge_exponent}").as_bytes()),
            "0E-1147483646"
        );
    }

    /// #1273: the all-zero-mantissa sibling of the test above --
    /// `normalize_extreme_literal_mantissa`'s `Err(frac_len)` arm has its
    /// own direct `parse_literal_exponent` call, a separate saturation site
    /// from the `Ok` arm the test above exercises. Both clamp to the floor.
    #[test]
    fn test_format_number_jq_compat_all_zero_mantissa_exponent_beyond_i128_range_1273() {
        let huge_exponent = "9".repeat(45);
        assert_eq!(
            format_number_jq_compat(format!("0.0e-{huge_exponent}").as_bytes()),
            "0E-1147483646"
        );
    }

    /// #1273: a multi-digit mantissa under a saturated exponent. Its shift
    /// is real (`123` shifts by 2) but cannot matter: the exponent is past
    /// the floor by any shift, so every digit is dropped (jq 1.7.1 prints
    /// `0E-1147483646` for it too).
    #[test]
    fn test_format_number_jq_compat_multidigit_mantissa_exponent_beyond_i128_range_1273() {
        let huge_exponent = "9".repeat(45);
        assert_eq!(
            format_number_jq_compat(format!("123e-{huge_exponent}").as_bytes()),
            "0E-1147483646"
        );
    }

    /// #1273 review round 2: folding the mantissa's `shift` into an exponent
    /// that parsed exactly can itself leave `i128` (`0.005e<i128::MIN+1>`
    /// shifts by -2). The fold saturates and the result is the floor, as for
    /// any exponent that far down (captured from jq 1.7.1).
    #[test]
    fn test_format_number_jq_compat_shift_fold_saturates_even_when_parse_does_not_1273() {
        // exponent text = i128::MIN + 1 -- parses exactly on its own.
        let near_min = (i128::MIN + 1).to_string();
        assert_eq!(
            format_number_jq_compat(format!("0.005e{near_min}").as_bytes()),
            "0E-1147483646"
        );
    }

    /// #1273 review round 2, `Err(frac_len)` sibling of the test above: the
    /// all-zero-mantissa arm's own `frac_len` subtraction can underflow
    /// `i128` too, and lands on the floor the same way.
    #[test]
    fn test_format_number_jq_compat_frac_len_sub_saturates_even_when_parse_does_not_1273() {
        let near_min = (i128::MIN + 1).to_string();
        assert_eq!(
            format_number_jq_compat(format!("0.00e{near_min}").as_bytes()),
            "0E-1147483646"
        );
    }

    /// #1273 review round 2: a zero-padded overlong exponent must not leak
    /// its padding. It used to be echoed verbatim; both signs now clamp
    /// (`1e-000..` to the floor, `0.0e000..` to `Emax`, as in jq 1.7.1).
    #[test]
    fn test_format_number_jq_compat_raw_exponent_echo_strips_leading_zeros_1273() {
        let huge_exponent = "9".repeat(45);
        assert_eq!(
            format_number_jq_compat(format!("1e-00000{huge_exponent}").as_bytes()),
            "0E-1147483646"
        );
        assert_eq!(
            format_number_jq_compat(format!("0.0e000{huge_exponent}").as_bytes()),
            "0E+999999999"
        );
    }

    /// #5508: the extreme-exponent rows of the issue, each captured from
    /// jq 1.7.1 (`echo <literal> | jq -c .`). A zero's exponent is clamped
    /// to `Emax` above and decNumber's floor below; a nonzero coefficient is
    /// rounded half-up on the first digit dropped at the floor, which can
    /// carry and lengthen it.
    #[test]
    fn test_format_number_jq_compat_extreme_exponent_clamp_and_floor_rounding_5508() {
        for (literal, expected) in [
            // A zero's exponent is raised or lowered to the bounds.
            ("0e999999999", "0E+999999999"),
            ("0e1000000000", "0E+999999999"),
            ("0e9999999999", "0E+999999999"),
            ("-0e9999999999", "-0E+999999999"),
            ("0.0e9999999999", "0E+999999999"),
            ("0.0e999999999", "0E+999999998"),
            // The fraction's shift is applied before the clamp, not after.
            ("0.0e1000000001", "0E+999999999"),
            ("0.00e1000000002", "0E+999999999"),
            ("0e-1147483646", "0E-1147483646"),
            ("0e-1147483647", "0E-1147483646"),
            ("0e-9999999999", "0E-1147483646"),
            ("0.0e-1147483645", "0E-1147483646"),
            ("0.00e-1147483646", "0E-1147483646"),
            // A coefficient at or above the floor keeps every digit.
            ("1e-1000000000", "1E-1000000000"),
            ("1e-1147483646", "1E-1147483646"),
            ("12.5e-1147483645", "1.25E-1147483644"),
            // Below it the first dropped digit rounds half-up.
            ("1e-1147483647", "0E-1147483646"),
            ("4.99999e-1147483647", "0E-1147483646"),
            ("5e-1147483647", "1E-1147483646"),
            ("-5e-1147483647", "-1E-1147483646"),
            ("0.5e-1147483646", "1E-1147483646"),
            ("0.5e-1147483647", "0E-1147483646"),
            ("94e-1147483648", "1E-1147483646"),
            ("12.5e-1146483646", "1.25E-1146483645"),
            ("12.5e-1147483646", "1.3E-1147483645"),
            ("-12.5e-1147483646", "-1.3E-1147483645"),
            ("1.50e-1147483646", "2E-1147483646"),
            ("123456789e-1147483650", "1.2346E-1147483642"),
            ("123456789e-1147483654", "1E-1147483646"),
            ("1234567895e-1147483656", "0E-1147483646"),
            // A carry lengthens the coefficient.
            ("99.5e-1147483647", "1.0E-1147483645"),
            ("9.95e-1147483645", "1.00E-1147483644"),
            ("99.95e-1147483645", "1.000E-1147483643"),
            // The issue's own table.
            ("0e999999999999999999999999", "0E+999999999"),
            ("0e1000000000", "0E+999999999"),
            ("1e-9999999999", "0E-1147483646"),
            ("1.5e-9999999999", "0E-1147483646"),
            ("0e-9999999999", "0E-1147483646"),
        ] {
            assert_eq!(
                format_number_jq_compat(literal.as_bytes()),
                expected,
                "{literal}"
            );
        }
    }

    /// `parse_literal_exponent`'s positive-sign saturation arm
    /// (`i128::MAX`), the counterpart to the `i128::MIN` case pinned above
    /// -- reached via `format_overflow_literal_mantissa` (a written
    /// exponent with no `-`, so `f64` parsing overflows to `+infinity`
    /// long before the exponent digit string itself overflows `i128`).
    /// `new_exp` saturating to `i128::MAX` is still far past the
    /// `1_000_000_000` overflow ceiling, so this correctly falls to the
    /// same DBL_MAX preview text as any other overflowed literal --
    /// oracle-verified against jq 1.7.1.
    #[test]
    fn test_format_number_jq_compat_overflow_exponent_beyond_i128_range_1270() {
        let huge_exponent = "9".repeat(45);
        assert_eq!(
            format_number_jq_compat(format!("1e{huge_exponent}").as_bytes()),
            "1.7976931348623157e+308"
        );
    }

    /// #1270's own repro, now at the floor (#5508): a 24-digit exponent is
    /// an `i128` it folds the mantissa's shift into exactly, and the result
    /// is far below decNumber's `Etiny`, so every digit is dropped and jq
    /// 1.7.1 prints the floor for each of these shapes (captured).
    #[test]
    fn test_format_number_jq_compat_astronomically_negative_exponent_preserves_digits_1270() {
        let exp24 = "9".repeat(24);
        for literal in [
            format!("1e-{exp24}"),
            format!("12.5e-{exp24}"),
            // All-zero mantissa (the `Err(frac_len)` branch).
            format!("0.0e-{exp24}"),
        ] {
            assert_eq!(
                format_number_jq_compat(literal.as_bytes()),
                "0E-1147483646",
                "{literal}"
            );
        }
    }

    /// #1177: a literal that parses to a nonzero but *subnormal* `f64`
    /// (below `f64::MIN_POSITIVE`, but still representable) used to render
    /// its mantissa as the literal text `"inf"` -- not valid JSON.
    /// `libm::pow(10.0, log10(abs_value).floor())` itself underflows to
    /// `0.0` at the extreme low end of the subnormal range, making
    /// `abs_value / 0.0 = +inf`. Verified live against jq 1.7.1.
    #[test]
    fn test_format_number_jq_compat_subnormal_preserves_mantissa_1177() {
        assert_eq!(format_number_jq_compat(b"5e-324"), "5E-324");
        assert_eq!(format_number_jq_compat(b"-5e-324"), "-5E-324");
        assert_eq!(format_number_jq_compat(b"1e-323"), "1E-323");
        assert_eq!(format_number_jq_compat(b"4.9e-324"), "4.9E-324");
        assert_eq!(format_number_jq_compat(b"9.9e-324"), "9.9E-324");
        assert_eq!(format_number_jq_compat(b"2.5e-320"), "2.5E-320");
        assert_eq!(format_number_jq_compat(b"1e-315"), "1E-315");
        assert_eq!(format_number_jq_compat(b"1e-310"), "1E-310");
    }

    /// #1177 review self-check: a normal (non-subnormal) tiny value right
    /// at and just above the `f64::MIN_POSITIVE` boundary (2.2250738585072014e-308)
    /// must still take the finite `log10`/`pow` path unchanged -- the new
    /// subnormal check uses `<`, not `<=`, so it doesn't over-broaden into
    /// values the existing path already handles correctly. All three
    /// literals here are individually confirmed `f64::is_normal() == true`
    /// (an earlier draft of this test used `1.5e-308`, which is actually
    /// *subnormal* -- `1.5 < 2.2250738585072014` -- and so silently tested
    /// the new code path instead of the old one it claimed to guard,
    /// caught in code review).
    #[test]
    fn test_format_number_jq_compat_normal_boundary_near_min_positive_unaffected_1177() {
        assert_eq!(format_number_jq_compat(b"2.3e-308"), "2.3E-308");
        assert_eq!(format_number_jq_compat(b"3e-308"), "3E-308");
        assert_eq!(format_number_jq_compat(b"1e-300"), "1E-300");
    }

    /// #930/#3257: an overflowed literal's mantissa can be arbitrarily long
    /// (it's document-controlled text). This used to be truncated to
    /// `MAX_RENDERED_MANTISSA_DIGITS` (100,000) before #3257 removed that
    /// cap -- real jq has none (oracle-verified past 500,000 digits, no
    /// ceiling found), so it renders every given digit here too. This
    /// literal's own digit count (150,001) exceeds the old cap, and its
    /// shifted exponent (150,399) still exceeds its own digit count, so it
    /// stays on the scientific path (`format_positive_shifted_plain`,
    /// #1244's own fix, correctly declines and falls through here -- see
    /// `test_format_number_jq_compat_overflow_huge_mantissa_stays_plain_when_digits_cover_it_1244`
    /// for the sibling case where the *same* overflow path picks plain
    /// instead). Pins the full, untruncated mantissa text and the exponent
    /// together, matching jq exactly rather than a bounded prefix.
    #[test]
    fn test_format_number_jq_compat_overflow_huge_mantissa_stays_full_past_the_old_cap_3257() {
        let mantissa = "9".repeat(150_000);
        let literal = format!("{mantissa}.5e400");
        let result = format_number_jq_compat(literal.as_bytes());
        let expected = format!("9.{}5E+150399", "9".repeat(149_999));
        assert_eq!(result, expected);
    }

    /// PR #3281 review: `format_number_jq_compat` (real output) is
    /// unconditionally uncapped by design (the test above), but
    /// `format_number_for_preview` -- the twin `stream_owned_value_json_jq`
    /// uses, reached only from `dump_truncated`'s tiny (14-29 byte)
    /// `PreviewSink` budget -- must stay cheap to *construct* regardless of
    /// how large the source literal is, or an adversarial multi-megabyte
    /// literal reaching an error message costs seconds just to build a
    /// string almost none of which is ever kept. Asserts the *mechanism*
    /// (`mantissa_str`'s own length is bounded) directly rather than via
    /// wall-clock timing, so a future regression here fails deterministically
    /// rather than only showing up as a slow CI run: confirmed live
    /// before this fix, previewing an error on a 50,000,000-digit literal
    /// took multiple seconds; after, well under the cap regardless of size.
    #[test]
    fn format_number_for_preview_bounds_mantissa_construction_cost_3281() {
        for digit_count in [1_000, 10_000_000] {
            let mantissa = "9".repeat(digit_count);
            let literal = format!("{mantissa}e400");
            let exp_pos = literal.find('e').unwrap();
            let result = normalize_extreme_literal_mantissa(
                &literal,
                exp_pos,
                Some(PREVIEW_MANTISSA_DIGIT_CAP),
            )
            .expect("nonzero mantissa");
            assert!(
                result.mantissa_str.len() <= PREVIEW_MANTISSA_DIGIT_CAP + 2,
                "mantissa_str must stay capped regardless of input size \
                 (digit_count={digit_count}): got {} chars",
                result.mantissa_str.len() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is the failure message for the assertion this test exists to make (#3281)"
            );
            // `digit_count` itself must stay the *true* size -- the cap only
            // bounds what gets copied into `mantissa_str`, never the count
            // notation-choice decisions need (see this function's own doc
            // comment).
            assert_eq!(result.digit_count, digit_count as i128);
        }

        // End-to-end: the actual entry point the streaming preview path
        // calls, confirming the same bound holds through the full
        // format_number_jq_compat_at dispatch, not just the inner helper.
        let huge = "9".repeat(10_000_000);
        let literal = format!("{huge}e400");
        let preview = format_number_for_preview(literal.as_bytes());
        assert!(
            preview.len() < 100,
            "preview output must stay small regardless of input size: got {} chars",
            preview.len() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is the failure message for the assertion this test exists to make (#3281)"
        );
        assert!(preview.starts_with("9.999999999"), "got: {preview}");
    }

    /// #1180: an insignificant leading zero or `+` in the mantissa's integer
    /// part used to be misread as its own significant leading digit,
    /// splicing the decimal point in one position too early (`007e-400` ->
    /// `0.07E-398` instead of `7E-400`) and leaking an un-normalized `+`
    /// straight into the output (`+0e-400` -> `+.0E-399` instead of
    /// `0E-400`). Only reachable by calling this `pub` function directly
    /// with a non-canonical mantissa spelling -- succinctly's own JSON/YAML
    /// literal-construction grammars already reject a leading zero or `+`
    /// before ever building a `NumberLiteral`, so no CLI input reaches this
    /// path with either spelling today.
    #[test]
    fn test_format_number_jq_compat_leading_zero_or_plus_mantissa_1180() {
        // Leading zero, both underflow and overflow directions.
        assert_eq!(format_number_jq_compat(b"007e-400"), "7E-400");
        assert_eq!(format_number_jq_compat(b"007e400"), "7E+400");
        // A leading zero ahead of more than one significant digit still
        // shifts by the significant digits' own count, not the raw
        // int-part length.
        assert_eq!(format_number_jq_compat(b"0070e-400"), "7.0E-399");
        // Leading zero(s) with no significant digit at all: same as a bare
        // `0`, falls into the genuinely-all-zero-mantissa case (#1178).
        assert_eq!(format_number_jq_compat(b"000e-400"), "0E-400");
        // Leading `+`, both alone and ahead of a genuine digit.
        assert_eq!(format_number_jq_compat(b"+0e-400"), "0E-400");
        assert_eq!(format_number_jq_compat(b"+1e400"), "1E+400");
    }

    /// #1180 review (Efficiency angle): stripping leading zeros is an O(k)
    /// scan over the leading-zero run. A document-controlled mantissa with
    /// a huge leading-zero run must still produce the correct, bounded
    /// output rather than hanging or blowing up -- trivially bounded here
    /// regardless of #3257's cap removal, since a leading-zero run trims
    /// away to a single significant digit (`"9"`), unlike
    /// `test_format_number_jq_compat_overflow_huge_mantissa_stays_full_past_the_old_cap_3257`
    /// above, whose huge mantissa has no leading zeros to trim and so never
    /// exercises this scan at all.
    #[test]
    fn test_format_number_jq_compat_huge_leading_zero_run_is_bounded_1180() {
        let mantissa = format!("{}9", "0".repeat(2_000_000));
        let literal = format!("{mantissa}e400");
        assert_eq!(format_number_jq_compat(literal.as_bytes()), "9E+400");
    }

    /// #1207: a genuinely-zero-mantissa literal (`value == 0.0`) picks
    /// notation on its own *shifted* exponent (written exponent minus the
    /// mantissa's fractional-zero-digit count, #1178's shift math), not the
    /// literal's raw written exponent the way `format_number_jq_compat`'s
    /// `exp == 0`/`(-5..0)` fast paths do for everything else -- before this
    /// fix, every zero-mantissa literal with a nonzero written exponent went
    /// straight to `format_near_zero_literal`'s unconditional scientific
    /// output, regardless of how small the resulting exponent magnitude
    /// actually was. Oracle-verified against jq 1.7.1 for the
    /// full boundary, shifted exponents -8..=2 (`0e{shifted}` has no
    /// fraction digits, so its shift is 0 and its shifted exponent equals
    /// its written one).
    #[test]
    fn test_format_number_jq_compat_zero_mantissa_notation_threshold_1207() {
        // Deep in scientific territory on the underflow side, and the one
        // step just past the decimal window's own boundary.
        assert_eq!(format_number_jq_compat(b"0e-8"), "0E-8");
        assert_eq!(format_number_jq_compat(b"0e-7"), "0E-7");
        // The decimal-expansion window: shifted exponent -6..=-1, i.e.
        // 6 down to 1 zeros after the point.
        assert_eq!(format_number_jq_compat(b"0e-6"), "0.000000");
        assert_eq!(format_number_jq_compat(b"0e-5"), "0.00000");
        assert_eq!(format_number_jq_compat(b"0e-4"), "0.0000");
        assert_eq!(format_number_jq_compat(b"0e-3"), "0.000");
        assert_eq!(format_number_jq_compat(b"0e-2"), "0.00");
        assert_eq!(format_number_jq_compat(b"0e-1"), "0.0");
        // Shifted exponent exactly 0: bare integer, no decimal point at all.
        assert_eq!(format_number_jq_compat(b"0e0"), "0");
        // Positive shifted exponent: scientific again.
        assert_eq!(format_number_jq_compat(b"0e1"), "0E+1");
        assert_eq!(format_number_jq_compat(b"0e2"), "0E+2");
        // Sign is preserved through every branch (`-0.0` is `value == 0.0`
        // too, and `log10(0)` is undefined so jq keeps the written sign
        // rather than trying to derive one).
        assert_eq!(format_number_jq_compat(b"-0e-8"), "-0E-8");
        assert_eq!(format_number_jq_compat(b"-0e-1"), "-0.0");
        assert_eq!(format_number_jq_compat(b"-0e0"), "-0");
        assert_eq!(format_number_jq_compat(b"-0e1"), "-0E+1");
        // A written fractional zero digit shifts the exponent exactly like
        // #1178's already-scientific case does, so the same classification
        // above is reachable via a *different* written exponent than the
        // no-fraction cases -- e.g. `0.0e-5`'s shift is -6 (written -5,
        // minus 1 fractional digit), landing in the same decimal window as
        // `0e-6` above despite a different written exponent.
        assert_eq!(format_number_jq_compat(b"0.0e-5"), "0.000000"); // shift -6
        assert_eq!(format_number_jq_compat(b"0.0e0"), "0.0"); // shift -1
        assert_eq!(format_number_jq_compat(b"0.0e1"), "0"); // shift 0
        assert_eq!(format_number_jq_compat(b"0.00e-1"), "0.000"); // shift -3
        assert_eq!(format_number_jq_compat(b"0.0000e-1"), "0.00000"); // shift -5
                                                                      // A genuinely-underflowed *nonzero* mantissa (`value == 0.0` from
                                                                      // parsing, but the literal's own digits are not all zero) never
                                                                      // enters this small-window notation regardless of its own shifted
                                                                      // exponent's magnitude -- unaffected by #1207, still always
                                                                      // scientific, matching #1099/#1178's existing coverage.
        assert_eq!(format_number_jq_compat(b"1e-400"), "1E-400");
    }

    /// #1226: extends #1207's shifted-exponent notation rule from zero
    /// mantissas to *nonzero* ones -- `format_number_jq_compat`'s `exp ==
    /// 0`/`(-5..0)` fast paths used the literal's raw written exponent for
    /// every nonzero mantissa too, so a mantissa with 2+ significant
    /// digits (shifting the true magnitude away from what's written) could
    /// land in the wrong notation. Oracle-verified against jq 1.7.1 for
    /// every case below.
    #[test]
    fn test_format_number_jq_compat_nonzero_mantissa_notation_threshold_1226() {
        // The issue's own repro set: written exponent -6 sits just outside
        // the *old*, too-narrow `-5..0` window, but shift 0 (single-digit
        // mantissa) means shifted exponent is also -6 -- inside the real
        // `-6..=-1` window, so this must be decimal, not scientific.
        assert_eq!(format_number_jq_compat(b"5e-6"), "0.000005");
        // One step further out: shifted exponent -7, still scientific.
        assert_eq!(format_number_jq_compat(b"1e-7"), "1E-7");
        // A multi-digit mantissa shifts the exponent further still: `123`
        // is 3 digits, shift 2, so `123e-6`'s shifted exponent is -4.
        assert_eq!(format_number_jq_compat(b"123e-6"), "0.000123");
        assert_eq!(format_number_jq_compat(b"999e-6"), "0.000999");
        // Trailing zeros in the mantissa survive the decimal expansion --
        // `100e-7`'s shifted exponent is -5 (shift 2), and its own
        // trailing "00" must appear after the leading "1", not be lost the
        // way a value-only renderer (`0.00001` from the parsed f64 alone)
        // would lose them.
        assert_eq!(format_number_jq_compat(b"100e-7"), "0.0000100");
        // Already-correct cases before this fix (written exponent already
        // sat inside the old window and happened to agree with the
        // shifted one) stay correct.
        assert_eq!(format_number_jq_compat(b"123e-5"), "0.00123");
        assert_eq!(format_number_jq_compat(b"1e-3"), "0.001");

        // Shifted exponent exactly 0 -- a case the old `exp == 0` fast
        // path only caught when the *written* exponent was also 0. A
        // multi-digit mantissa can reach shifted exponent 0 via a
        // *nonzero* written exponent instead: `50e-1` (shift 1, written
        // -1) keeps its own trailing zero as `5.0`, not the bare `5` a
        // value-based renderer would give (`50e-1` and `5e0` parse to the
        // identical `f64`). `15e-1` (shift 1, written -1) similarly keeps
        // its own fractional digit as `1.5`. `0.5e1` (shift -1, written 1)
        // has no fractional remainder after normalizing, so it *does*
        // collapse to the bare integer `5`.
        assert_eq!(format_number_jq_compat(b"50e-1"), "5.0");
        assert_eq!(format_number_jq_compat(b"15e-1"), "1.5");
        assert_eq!(format_number_jq_compat(b"0.5e1"), "5");
        assert_eq!(format_number_jq_compat(b"5e-1"), "0.5");

        // Many-significant-digit mantissas at shifted exponent 0 stay
        // plain decimal regardless of digit count (unlike the *positive*
        // shifted-exponent side, tracked separately as #1244).
        assert_eq!(
            format_number_jq_compat(b"99999999999999e-13"),
            "9.9999999999999"
        );
        assert_eq!(
            format_number_jq_compat(b"12345678901234e-13"),
            "1.2345678901234"
        );

        // Sign is preserved through every branch.
        assert_eq!(format_number_jq_compat(b"-5e-6"), "-0.000005");
        assert_eq!(format_number_jq_compat(b"-50e-1"), "-5.0");
        assert_eq!(format_number_jq_compat(b"-0.5e1"), "-5");

        // Already-correct positive-exponent cases (untouched by #1226,
        // which only widens the negative-side window) stay correct.
        assert_eq!(format_number_jq_compat(b"5e0"), "5");
        assert_eq!(format_number_jq_compat(b"1e1"), "1E+1");
        assert_eq!(format_number_jq_compat(b"5e1"), "5E+1");

        // A genuinely-underflowed *nonzero* mantissa (`!value.is_normal()`,
        // #1099/#1177) never enters this notation window regardless of its
        // own shifted exponent's magnitude -- unaffected by #1226, routed
        // through `format_near_zero_literal`'s subnormal path instead,
        // still always scientific.
        assert_eq!(format_number_jq_compat(b"1e-400"), "1E-400");
    }

    /// #1206 bug 1: the scientific-notation path's mantissa rendering used
    /// to re-derive the mantissa from the parsed `f64` via
    /// `libm::log10`/`libm::pow`, then unconditionally trim trailing zeros
    /// -- losing a source spelling's own trailing zeros the way #993
    /// already established `NumberLiteral` rendering must not. Fixed by
    /// reusing the `normalize_extreme_literal_mantissa`-derived,
    /// source-digit-preserving mantissa/shifted-exponent pair every other
    /// scientific-notation-producing path here already uses. Every case
    /// below oracle-verified against jq 1.7.1.
    #[test]
    fn test_format_number_jq_compat_scientific_notation_preserves_trailing_zeros_1206() {
        assert_eq!(format_number_jq_compat(b"1.50e10"), "1.50E+10");
        assert_eq!(format_number_jq_compat(b"2.500e-20"), "2.500E-20");
        assert_eq!(format_number_jq_compat(b"1.20e6"), "1.20E+6");
        assert_eq!(format_number_jq_compat(b"3.000e100"), "3.000E+100");
        assert_eq!(format_number_jq_compat(b"5.0e-7"), "5.0E-7");
        assert_eq!(format_number_jq_compat(b"-5.0e-7"), "-5.0E-7");
    }

    /// #1206 bug 2: the same `f64`-arithmetic mantissa rendering's "snap to
    /// nearest integer if very close" heuristic
    /// (`(value.round() - value).abs() < 1e-10`) didn't re-validate the
    /// snapped result was still `< 10`, so a mantissa arbitrarily close to
    /// (but strictly less than) the next power of ten could round up to
    /// exactly `10` -- violating scientific notation's own `[1, 10)`
    /// single-leading-digit invariant and silently producing a
    /// *numerically wrong* value/exponent pair, not just an imprecise
    /// spelling. The string-based mantissa this now reuses has no such
    /// snapping step at all, so the invariant can't be violated regardless
    /// of how close the source digits sit to a power-of-ten boundary.
    /// Oracle-verified against jq 1.7.1.
    #[test]
    fn test_format_number_jq_compat_scientific_notation_mantissa_stays_below_ten_1206() {
        assert_eq!(
            format_number_jq_compat(b"9.9999999999999e-64"),
            "9.9999999999999E-64"
        );
        assert_eq!(
            format_number_jq_compat(b"9.9999999999999e-307"),
            "9.9999999999999E-307"
        );
        assert_eq!(
            format_number_jq_compat(b"9.999999999999999e300"),
            "9.999999999999999E+300"
        );
        assert_eq!(
            format_number_jq_compat(b"-9.9999999999999e-64"),
            "-9.9999999999999E-64"
        );
    }

    /// #1244: a large positive-magnitude literal's plain-vs-scientific
    /// notation choice depends on real jq's own significant-digit count
    /// (`shifted_exp < digit_count`), not a simple exponent window the way
    /// the negative side (#1226) does. Both of this issue's own
    /// oracle-verified repros: `500000e-1` (shifted exponent `4`, but `6`
    /// given digits -- stays plain) and `99999999999999e1` (shifted
    /// exponent `14`, but only `14` given digits -- one short, goes
    /// scientific).
    #[test]
    fn test_format_number_jq_compat_positive_shifted_exponent_digit_count_threshold_1244() {
        assert_eq!(format_number_jq_compat(b"500000e-1"), "50000.0");
        assert_eq!(
            format_number_jq_compat(b"99999999999999e1"),
            "9.9999999999999E+14"
        );
        // Negative-sign counterpart, same digit-count/shift relationship.
        assert_eq!(format_number_jq_compat(b"-500000e-1"), "-50000.0");
        // More given digits than the shift needs: extra digits land after
        // the decimal point, matching real jq's own `1200000000.00`.
        assert_eq!(format_number_jq_compat(b"120000000000e-2"), "1200000000.00");
        // A single given digit can never cover any positive shift -- always
        // scientific, regardless of how large the shift is.
        assert_eq!(format_number_jq_compat(b"1e10"), "1E+10");
        // Exactly enough digits to cover the shift with none left over: no
        // trailing decimal point. A nonzero written exponent, so this
        // actually reaches `format_positive_shifted_plain` (a written
        // exponent of `0` is intercepted earlier by this function's own
        // `exp == 0` fast path -- see #1264).
        assert_eq!(format_number_jq_compat(b"999.99e2"), "99999");
    }

    /// #1253: `format_number_jq_compat`'s scientific-notation mantissa used
    /// to inherit `MAX_RENDERED_MANTISSA_DIGITS` (originally tuned for the
    /// overflow/near-zero paths only) via #1206's shared string-based
    /// rendering, silently truncating an *ordinary*, normal-magnitude
    /// literal's mantissa at 32 significant digits even though its notation
    /// choice (scientific, `shifted_exp >= digit_count`) was already
    /// correct. Real jq preserves full literal precision unconditionally
    /// (oracle-verified up to 100,000 significant digits) -- this pins the
    /// issue's own 44-digit repro round-tripping exactly, well past the old
    /// 32-digit cap.
    #[test]
    fn test_format_number_jq_compat_scientific_mantissa_precision_above_old_cap_1253() {
        assert_eq!(
            format_number_jq_compat(b"1.234567890123456789012345678901234567890123e50"),
            "1.234567890123456789012345678901234567890123E+50"
        );
    }

    /// #1253 review: `format_positive_shifted_plain`'s `shifted_exp <
    /// digit_count` rule was originally wired into `format_number_jq_compat`
    /// only, leaving `format_overflow_literal_mantissa` -- reached once the
    /// literal's own magnitude already overflows `f64` -- unconditionally
    /// scientific regardless of digit count. An overflowed *value* doesn't
    /// mean the *literal* lacks enough given digits to stay plain: 400
    /// given nines is itself an `f64` overflow (`9e399` alone already
    /// exceeds `f64::MAX`), yet real jq still renders every one of those
    /// 400 given digits plainly, since `shifted_exp` (399) is still less
    /// than `digit_count` (400) -- oracle-verified against jq 1.7.1.
    #[test]
    fn test_format_number_jq_compat_overflow_huge_mantissa_stays_plain_when_digits_cover_it_1244() {
        let mantissa = "9".repeat(400);
        assert_eq!(
            format_number_jq_compat(format!("{mantissa}e0").as_bytes()),
            mantissa
        );
        // One digit short of covering the shift: falls back to scientific,
        // same as the non-overflow path's own boundary (#1244).
        assert_eq!(
            format_number_jq_compat(format!("{mantissa}e1").as_bytes()),
            format!("9.{}E+400", "9".repeat(399))
        );
    }

    /// #1274 fix: `format_overflow_literal_mantissa` used to flip a literal
    /// with more than 100,001 significant digits from plain to (truncated)
    /// scientific notation even when the literal's own given digits were
    /// enough to cover the shift and stay plain -- `format_positive_shifted_plain`'s
    /// decision used the true `digit_count`, but `mantissa_str` had already
    /// been truncated to the render cap (removed entirely by #3257) before
    /// that decision could see it. Fixed by deciding eligibility on the
    /// cap-independent `new_exp`/`digit_count` first and only then fetching
    /// an uncapped mantissa when eligible. Real jq stays plain at this
    /// scale unconditionally (oracle-verified past 500,000 digits, no
    /// ceiling found).
    ///
    /// This test used to pin the pre-fix divergence at exactly the old
    /// cap's boundary (`git log` has the characterization-test version); it
    /// now pins the fix instead: both sides of that old boundary, plus a
    /// scale well past it, stay plain and match real jq exactly.
    #[test]
    fn test_format_number_jq_compat_overflow_plain_stays_plain_past_the_render_cap_1274() {
        let at_cap = "9".repeat(100_001); // one past the old 100,000-digit cap
        assert_eq!(
            format_number_jq_compat(format!("{at_cap}e0").as_bytes()),
            at_cap,
            "at 100,001 given digits: stays plain"
        );

        let past_cap = "9".repeat(100_002); // two past the old cap
        assert_eq!(
            format_number_jq_compat(format!("{past_cap}e0").as_bytes()),
            past_cap,
            "at 100,002 given digits: previously flipped to truncated \
             scientific -- now stays plain, matching real jq"
        );

        // Well past the old cap (2x), to prove this is genuinely unbounded
        // now, not just a boundary shifted by one -- oracle-verified
        // against real jq up to 500,000 digits, no ceiling found.
        let well_past_cap = "3".repeat(200_000);
        assert_eq!(
            format_number_jq_compat(format!("{well_past_cap}e0").as_bytes()),
            well_past_cap
        );
    }

    /// #1274 review: the magnitude-`< 1` branch of
    /// `normalize_extreme_literal_mantissa` (a leading-zero-fraction
    /// mantissa, e.g. `0.999...e400`), reached via the same
    /// `format_overflow_literal_mantissa` plain-eligibility path as the
    /// magnitude-`>= 1` case `test_format_number_jq_compat_overflow_plain_stays_plain_past_the_render_cap_1274`
    /// above already covers -- but a *different* code path inside
    /// `normalize_extreme_literal_mantissa` (the `int_part.is_empty()` arm,
    /// not the `else` arm), so it needed its own coverage: a full round-trip
    /// test on only the `else` arm doesn't exercise this one at all.
    #[test]
    fn test_format_number_jq_compat_overflow_plain_stays_plain_past_the_render_cap_fraction_branch_1274(
    ) {
        // `0.` + 100,002 nines + `e400`: mantissa shift is `-1` (leading
        // nonzero fractional digit at position 0), so `new_exp = 400 - 1 =
        // 399`, still `< digit_count` (100,002) -- plain-eligible. Unlike
        // the magnitude->=1 sibling test above, `new_exp` doesn't land on
        // `digit_count - 1` here, so the correct output isn't a bare
        // integer -- it's the decimal point inserted 400 digits in
        // (oracle-verified against real jq 1.7.1).
        let digits = "9".repeat(100_002); // two past the old 100,000-digit cap
        let expected = format!("{}.{}", "9".repeat(400), "9".repeat(99_602));
        assert_eq!(
            format_number_jq_compat(format!("0.{digits}e400").as_bytes()),
            expected,
            "magnitude < 1, past the render cap: stays plain, matching real jq"
        );
    }

    /// #1274 review: `digit_count` -- not `shifted_exp` -- is what actually
    /// needs to be large to trigger this bug class, so it's reachable even
    /// through `format_number_jq_compat`'s
    /// *ordinary* (non-overflow) path, for a perfectly ordinary-magnitude
    /// value with an enormous fractional part -- previously undetected
    /// because every other test in this area happened to pair a huge digit
    /// count with a huge shift (the overflow path's own territory). Also
    /// covers `format_shifted_mantissa`'s `shifted_exp == 0` window
    /// directly (`shift = 0` here, both cases), which -- unlike
    /// `format_positive_shifted_plain` -- has no scientific fallback to
    /// silently mask a truncated mantissa behind at all: it must always
    /// render every given digit.
    #[test]
    fn test_format_number_jq_compat_ordinary_path_plain_stays_plain_past_the_render_cap_1274() {
        let frac = "9".repeat(150_000);
        // shift = 0 (single leading digit `7`): exercises
        // `format_shifted_mantissa`'s `shifted_exp == 0` arm directly.
        assert_eq!(
            format_number_jq_compat(format!("7.{frac}e0").as_bytes()),
            format!("7.{frac}"),
            "ordinary (non-overflow) path, shifted_exp == 0, digit_count past the cap"
        );

        // A modest positive shift, still nowhere near overflowing `f64`,
        // routes through `format_positive_shifted_plain` instead --
        // exercising this bug class's other branch on the ordinary path.
        let int_part = "1".repeat(50);
        assert_eq!(
            format_number_jq_compat(format!("{int_part}.{frac}e0").as_bytes()),
            format!("{int_part}.{frac}"),
            "ordinary (non-overflow) path, positive shifted_exp, digit_count past the cap"
        );
    }

    /// `depth` levels of single-element array nesting: `[[[...[Null]...]]]`.
    fn linear_array_nest(depth: usize) -> OwnedValue {
        let mut v = OwnedValue::Null;
        for _ in 0..depth {
            v = OwnedValue::array_from(vec![v]);
        }
        v
    }

    /// #1005: a value built at query-evaluation time (e.g. a `reduce`
    /// accumulator growing one array level per iteration) has no adversarial
    /// *document* behind it, so #998's input-side guards never see it -
    /// `to_json`/`==` must each independently refuse to recurse past the
    /// same limit rather than overflow the stack.
    ///
    /// #6887: the marshal error names the first non-finite number in the order the writer visits
    /// the entries (a sorted write visits them by key), with one wrap per node down to it.
    #[test]
    fn yq_non_finite_json_error_follows_the_writers_order_6887() {
        let wrap = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
        let object = OwnedValue::object_from([
            ("b".to_string(), OwnedValue::Float(f64::INFINITY)),
            (
                "a".to_string(),
                OwnedValue::array_from(vec![OwnedValue::Float(f64::NAN)]),
            ),
        ]);
        // Insertion order meets `b` first, one level down: two wraps.
        assert_eq!(
            object.yq_non_finite_json_error(false),
            Some(format!("{wrap}{wrap}json: unsupported value: +Inf"))
        );
        // A sorted write meets `a` first, two levels down: three wraps.
        assert_eq!(
            object.yq_non_finite_json_error(true),
            Some(format!("{wrap}{wrap}{wrap}json: unsupported value: NaN"))
        );
        assert_eq!(OwnedValue::Int(1).yq_non_finite_json_error(true), None);
        assert_eq!(
            OwnedValue::go_non_finite_float_text(f64::NEG_INFINITY),
            "-Inf"
        );
    }

    /// Since #5497 jq's writer stops at jq's own print depth, writing the marker there, so
    /// `to_json` never recurses as far as the limit; yq's writer prints the whole value and
    /// keeps the guard.
    #[test]
    fn to_json_yq_panics_past_nesting_depth_limit_1005() {
        let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
        // Under the limit: succeeds (doesn't panic).
        let _ = under.to_json_yq();

        let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over.to_json_yq()));
        assert!(
            result.is_err(),
            "to_json_yq should panic at MAX_VALUE_TREE_DEPTH"
        );
        assert_eq!(
            over.to_json(),
            format!(
                "{}{SKIPPED_TOO_DEEP}{}",
                "[".repeat(JQ_MAX_PRINT_DEPTH + 1),
                "]".repeat(JQ_MAX_PRINT_DEPTH + 1)
            )
        );
    }

    /// jq's writer prints a value exactly [`JQ_MAX_PRINT_DEPTH`] levels down, scalars
    /// included, and nothing below it (#5497).
    #[test]
    fn to_json_prints_the_marker_past_print_depth_5497() {
        let at = linear_array_nest(JQ_MAX_PRINT_DEPTH);
        assert_eq!(
            at.to_json(),
            format!(
                "{}null{}",
                "[".repeat(JQ_MAX_PRINT_DEPTH),
                "]".repeat(JQ_MAX_PRINT_DEPTH)
            )
        );
        let past = linear_array_nest(JQ_MAX_PRINT_DEPTH + 1);
        assert!(past.to_json().contains("[<skipped: too deep>]"));
        assert!(!past.to_json_yq().contains("skipped"));
        assert!(!past.to_json_input_bridge().contains("skipped"));
    }

    /// #3261: unlike `to_json` above, `to_json_for_reindex` is reached from
    /// `reduce`/`foreach`'s own per-iteration reindex bridge with no CLI
    /// boundary in between to `catch_unwind` it -- so, since #1371's own
    /// documented contract for this shape
    /// (`docs/compliance/jq/limitations.md`) is a clean `nesting depth
    /// exceeds limit of 384` diagnostic at exit 5, it must report an
    /// `EvalError` instead of panicking. Before this fix it panicked
    /// uncaught (exit 101) via the exact same assert `to_json` still uses.
    #[test]
    fn to_json_for_reindex_reports_clean_error_past_nesting_depth_limit_3261() {
        let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
        // Under the limit: succeeds.
        assert!(under.to_json_for_reindex::<JqSemantics>().is_ok());

        let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        let err = over
            .to_json_for_reindex::<JqSemantics>()
            .expect_err("to_json_for_reindex should report an error at MAX_VALUE_TREE_DEPTH");
        assert_eq!(err.to_string(), "nesting depth exceeds limit of 384");
    }

    /// #4154: a scalar root's bridge index is written directly rather than
    /// built by the scanner. It must be the index `build_reindex` makes over
    /// the same text -- IB, BP, rank directories, the bridge-token flag -- and
    /// must read the same value back, for every kind of leaf the bridge spells
    /// and for strings that cross the 64-byte word boundaries or hold
    /// structural characters. Every container root must stay on the general
    /// build.
    #[test]
    fn scalar_root_bridge_index_matches_the_general_build_4154() {
        use crate::json::JsonIndex;
        let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());
        let mut scalars = vec![
            OwnedValue::Null,
            OwnedValue::Bool(true),
            OwnedValue::Bool(false),
            OwnedValue::Int(0),
            OwnedValue::Int(-7),
            OwnedValue::Int(i64::MIN),
            OwnedValue::Float(1.5),
            OwnedValue::Float(-0.0),
            OwnedValue::Float(1e300 * 1e300),
            OwnedValue::Float(-1e300 * 1e300),
            OwnedValue::Float(f64::NAN),
            literal("1"),
            literal("1.0"),
            literal("1e400"),
            literal("100000000000000000000"),
            OwnedValue::String("".into()),
            OwnedValue::String("q\"b\\s\n\u{1}\u{7f}é😀".into()),
            OwnedValue::String("{}[],:\"[{".into()),
            OwnedValue::String("  padded  ".into()),
        ];
        // Escapes the writer emits (quote, backslash, newline, `\u00XX`) in
        // runs that straddle each word boundary.
        for n in [30, 31, 32, 33, 62, 63, 64, 65] {
            scalars.push(OwnedValue::String("\"".repeat(n).into()));
            scalars.push(OwnedValue::String("\\".repeat(n).into()));
            scalars.push(OwnedValue::String("\n\u{1}".repeat(n).into()));
        }
        for n in [60, 61, 62, 63, 64, 65, 126, 127, 128, 129, 1000] {
            scalars.push(OwnedValue::String("x".repeat(n).into()));
            scalars.push(OwnedValue::String(format!("{{{}", "[,]".repeat(n)).into()));
        }
        for value in &scalars {
            let doc = value.reindexed::<JqSemantics>().unwrap();
            let general = JsonIndex::build_reindex(doc.text().as_bytes());
            assert_eq!(doc.index.ib(), general.ib(), "IB for {:?}", doc.text());
            assert_eq!(doc.index.ib_len(), general.ib_len());
            for p in 0..=doc.index.ib_len() + 1 {
                assert_eq!(doc.index.ib_rank1(p), general.ib_rank1(p), "ib_rank1({p})");
            }
            assert!(format!("{:?}", doc.index).contains("bridge_tokens: true"));
            assert_eq!(doc.index.bp().words(), general.bp().words());
            assert_eq!(doc.index.bp().len(), general.bp().len());
            let general_root = general.root(doc.text().as_bytes());
            assert_eq!(
                format!("{:?}", doc.root().value()),
                format!("{:?}", general_root.value()),
                "root value for {:?}",
                doc.text()
            );
            assert!(doc.root().first_child().is_none());
            assert!(doc.root().next_sibling().is_none());
            assert!(!doc.registered, "a scalar has no storage to register");

            let bridge = value.input_bridge_doc();
            let general = JsonIndex::build_reindex(bridge.text().as_bytes());
            assert_eq!(bridge.index.ib(), general.ib());
            assert_eq!(bridge.index.bp().words(), general.bp().words());
            let plain = value.reindexed_without_provenance::<JqSemantics>().unwrap();
            let general = JsonIndex::build_reindex(plain.text().as_bytes());
            assert_eq!(plain.index.ib(), general.ib());
            assert_eq!(plain.index.bp().words(), general.bp().words());
        }
        // A container root is not a scalar: its bridge index is the general
        // build's, which this pins by the nodes it holds.
        let array = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        let doc = array.reindexed::<JqSemantics>().unwrap();
        assert!(doc.root().first_child().is_some());
        assert_eq!(doc.index.bp().len(), 4);
    }

    /// #4217: a scalar document's index buffers are recycled into the next
    /// one. Whatever the dropped document left in them -- a longer interest
    /// bitmap, a larger rank directory, stale bits -- must not reach the
    /// next, whichever way the lengths run, and two documents alive at once
    /// must still be told apart by `document_token` (which a shared index
    /// would collapse: it is derived from the index's address).
    #[cfg(feature = "std")]
    #[test]
    fn recycled_scalar_index_buffers_leave_no_trace_and_identity_is_kept_4217() {
        use crate::jq::document::DocumentCursor;
        let long = OwnedValue::String("x".repeat(1000).into());
        let short = OwnedValue::Int(7);
        let mid = OwnedValue::String("y".repeat(100).into());
        // Long, short and mid in every order, each pair twice: the first
        // document of a pair leaves its buffers behind and the second, of a
        // different length, must read as if built fresh.
        for (first, second) in [
            (&long, &short),
            (&short, &long),
            (&mid, &short),
            (&short, &mid),
            (&long, &mid),
            (&mid, &long),
        ] {
            drop(first.reindexed::<JqSemantics>().unwrap());
            let doc = second.reindexed::<JqSemantics>().unwrap();
            let fresh = crate::json::JsonIndex::build_reindex(doc.text().as_bytes());
            assert_eq!(doc.index.ib(), fresh.ib(), "IB after {first:?}");
            assert_eq!(doc.index.ib_len(), fresh.ib_len());
            for p in 0..=doc.index.ib_len() + 1 {
                assert_eq!(doc.index.ib_rank1(p), fresh.ib_rank1(p), "ib_rank1({p})");
            }
            assert_eq!(doc.index.bp().words(), fresh.bp().words());
            assert_eq!(doc.index.bp().len(), fresh.bp().len());
        }

        // Two live documents: distinct tokens, and a recycled one does not
        // take over a live neighbour's.
        let (a, b) = (
            OwnedValue::Int(5).reindexed::<JqSemantics>().unwrap(),
            OwnedValue::Int(6).reindexed::<JqSemantics>().unwrap(),
        );
        assert_ne!(a.root().document_token(), b.root().document_token());
        let (ta, tb) = (a.root().document_token(), b.root().document_token());
        drop(b);
        let c = OwnedValue::Int(8).reindexed::<JqSemantics>().unwrap();
        assert_eq!(a.root().document_token(), ta);
        assert_ne!(c.root().document_token(), ta);
        assert_eq!(a.text(), "5e0e1");
        assert_eq!(c.text(), "8e0e1");
        let _ = tb;
    }

    /// #4217: the free list is bounded, so a burst of live scalar documents
    /// does not leave their buffers pinned afterwards, and a document with a
    /// long token is not kept at all.
    #[cfg(feature = "std")]
    #[test]
    fn scalar_index_pool_is_bounded_4217() {
        let live: Vec<ReindexedDoc> = (0..64)
            .map(|i| OwnedValue::Int(i).reindexed::<JqSemantics>().unwrap())
            .collect();
        drop(live);
        let before = scalar_index_pool::len();
        assert!(before <= scalar_index_pool::KEPT);
        assert!(before > 0, "the burst's buffers were kept");
        // 100 KB of token: its interest bitmap is 1,600 words, past `is_small`.
        drop(
            OwnedValue::String("z".repeat(100_000).into())
                .reindexed::<JqSemantics>()
                .unwrap(),
        );
        // The document took one set from the list (and grew it past keeping);
        // it gave nothing back.
        assert_eq!(scalar_index_pool::len(), before - 1, "a big index is kept");
    }

    /// #4219: `ReindexedDoc::new` takes `scalar_root` from the value's variant,
    /// not from the text, so a serializer that ever wrapped or padded a scalar
    /// (a BOM, a leading newline, a wrapper for a new variant) would be indexed
    /// as a different document with no failure. Every non-container variant,
    /// through every route that builds a `ReindexedDoc`, must write exactly one
    /// token at offset 0, and the length-only index must equal the scanner's on
    /// the interest bits, their rank at every position, and the parentheses.
    ///
    /// The variant census below is an exhaustive `match` with no wildcard: a
    /// new `OwnedValue` variant stops this test compiling until it has a case.
    #[test]
    fn every_scalar_variant_bridges_as_one_token_at_offset_zero_4219() {
        use crate::json::JsonIndex;
        let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());

        #[derive(Default)]
        struct Seen {
            null: bool,
            boolean: bool,
            int: bool,
            float: bool,
            nan_instance: bool,
            infinity: bool,
            number_literal: bool,
            string: bool,
        }
        let mut seen = Seen::default();

        let scalars = vec![
            OwnedValue::Null,
            OwnedValue::Bool(true),
            OwnedValue::Bool(false),
            OwnedValue::Int(0),
            OwnedValue::Int(-1),
            OwnedValue::Int(i64::MAX),
            OwnedValue::Int(i64::MIN),
            // A computed float spells its digits as the bridge's own token.
            OwnedValue::Float(0.0),
            OwnedValue::Float(-0.0),
            OwnedValue::Float(1.5),
            OwnedValue::Float(0.1 + 0.2),
            OwnedValue::Float(1e300),
            OwnedValue::Float(f64::MIN_POSITIVE),
            OwnedValue::Float(f64::INFINITY),
            OwnedValue::Float(f64::NEG_INFINITY),
            OwnedValue::Float(1e300 * 1e300),
            OwnedValue::Float(f64::NAN),
            OwnedValue::Float(-f64::NAN),
            OwnedValue::Float(f64::from_bits(0x7ff0_0000_0000_0001)),
            OwnedValue::fresh_nan_instance(false),
            OwnedValue::fresh_nan_instance(true),
            OwnedValue::document_nan_instance(false, 0x1000),
            literal("0"),
            literal("-0"),
            literal("1"),
            literal("1.0"),
            literal("1.50"),
            literal("1e2"),
            literal("1E-2"),
            literal("1e400"),
            literal("-1e400"),
            literal("1e-400"),
            literal("100000000000000000000"),
            literal("0.1000000000000000055511151231257827"),
            literal(&"9".repeat(400)),
            OwnedValue::String("".into()),
            OwnedValue::String(" ".into()),
            OwnedValue::String("\n".into()),
            OwnedValue::String("\u{feff}".into()),
            OwnedValue::String("[".into()),
            OwnedValue::String("{\"a\": [1, 2]}".into()),
            OwnedValue::String("1 2".into()),
            OwnedValue::String("q\"b\\s\n\u{1}\u{7f}é😀".into()),
            OwnedValue::String("x".repeat(200).into()),
        ];
        for value in &scalars {
            match value {
                OwnedValue::Null => seen.null = true,
                OwnedValue::Bool(_) => seen.boolean = true,
                OwnedValue::SpelledScalar(..) => unreachable!("not in the scalar table above"),
                OwnedValue::Int(_) => seen.int = true,
                OwnedValue::Float(f) if f.is_infinite() => seen.infinity = true,
                OwnedValue::Float(_) => seen.float = true,
                OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if is_nan_instance(*f) => {
                    seen.nan_instance = true;
                }
                OwnedValue::NumberLiteral(..) => seen.number_literal = true,
                OwnedValue::String(_) => seen.string = true,
                OwnedValue::Array(_) | OwnedValue::Object(_) => {
                    panic!("a container is not a scalar root: {value:?}")
                }
            }
            assert!(value.is_scalar_root(), "{value:?}");

            // Every route that hands `ReindexedDoc::new` a `scalar_root` flag:
            // `reindexed` and `reindexed_without_provenance` (each under both
            // modes' spellings) and `input_bridge_doc`.
            let docs = [
                ("reindexed/jq", value.reindexed::<JqSemantics>().unwrap()),
                ("reindexed/yq", value.reindexed::<YqSemantics>().unwrap()),
                (
                    "reindexed_without_provenance/jq",
                    value.reindexed_without_provenance::<JqSemantics>().unwrap(),
                ),
                (
                    "reindexed_without_provenance/yq",
                    value.reindexed_without_provenance::<YqSemantics>().unwrap(),
                ),
                ("input_bridge_doc", value.input_bridge_doc()),
            ];
            for (route, doc) in &docs {
                let text = doc.text();
                let bytes = text.as_bytes();
                let what = format!("{route} of {value:?}: {text:?}");

                // One token at offset 0: not empty, nothing before or after it.
                assert!(!text.is_empty(), "empty text, {what}");
                assert_eq!(text, text.trim_matches([' ', '\n', '\t', '\r']), "{what}");
                assert!(!text.starts_with('\u{feff}'), "BOM, {what}");

                // The scanner, which reads the text rather than the variant,
                // must see that one token too -- a second token or a container
                // would show as another interest bit or a longer BP.
                let general = JsonIndex::build_reindex(bytes);
                assert_eq!(general.ib_rank1(general.ib_len()), 1, "{what}");
                assert_eq!(general.ib()[0] & 1, 1, "interest bit at 0, {what}");
                assert_eq!(general.bp().len(), 2, "one leaf pair, {what}");

                let index = &doc.index;
                assert_eq!(index.ib_len(), general.ib_len(), "{what}");
                assert_eq!(index.ib(), general.ib(), "IB, {what}");
                for p in 0..=general.ib_len() + 1 {
                    assert_eq!(
                        index.ib_rank1(p),
                        general.ib_rank1(p),
                        "ib_rank1({p}), {what}"
                    );
                }
                assert_eq!(index.bp().len(), general.bp().len(), "BP len, {what}");
                assert_eq!(index.bp().words(), general.bp().words(), "BP, {what}");
                assert!(
                    format!("{index:?}").contains("bridge_tokens: true"),
                    "{what}"
                );
                assert!(
                    !doc.registered,
                    "a scalar has no storage to register, {what}"
                );
            }
        }

        // Every variant had a case; the match above has no wildcard, so a new
        // variant fails to compile before this can pass vacuously.
        let Seen {
            null,
            boolean,
            int,
            float,
            nan_instance,
            infinity,
            number_literal,
            string,
        } = seen;
        assert!(
            null && boolean && int && float && nan_instance && infinity && number_literal && string
        );
    }

    /// #3479: the reindex bridge text is written in one pass now; it must be the
    /// bytes the nested per-node form wrote, for every kind of leaf the bridge
    /// has a spelling for (computed floats, NaN instances, infinities, number
    /// literals, escapes) and for the depth error at the limit.
    #[test]
    fn reindex_text_matches_the_nested_form_3479() {
        let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());
        let leaves = vec![
            OwnedValue::Null,
            OwnedValue::Bool(true),
            OwnedValue::Bool(false),
            OwnedValue::Int(0),
            OwnedValue::Int(i64::MIN),
            OwnedValue::Int(i64::MAX),
            OwnedValue::Float(1.5),
            OwnedValue::Float(-0.0),
            OwnedValue::Float(1e300 * 1e300),
            OwnedValue::Float(-1e300 * 1e300),
            OwnedValue::Float(f64::NAN),
            literal("1"),
            literal("1.0"),
            literal("1e100"),
            // #1071: a document non-finite rides the bridge as its numbered token.
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".NaN".into()),
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-.INF".into()),
            literal("-0.0"),
            literal("1e400"),
            literal("100000000000000000000"),
            OwnedValue::String("".into()),
            OwnedValue::String("plain".into()),
            OwnedValue::String("q\"b\\s\n\r\t\u{8}\u{c}\u{1}\u{7f}é😀".into()),
        ];
        let mut values = leaves.clone();
        values.push(OwnedValue::array_from(leaves.clone()));
        values.push(OwnedValue::array_from(vec![]));
        values.push(OwnedValue::object_from(vec![]));
        values.push(OwnedValue::object_from(
            leaves
                .iter()
                .enumerate()
                .map(|(i, v)| (format!("k\"{i}\n"), v.clone()))
                .collect::<Vec<_>>(),
        ));
        values.push(OwnedValue::object_from([
            (
                "a".to_string(),
                OwnedValue::array_from(vec![
                    OwnedValue::object_from([("b".to_string(), OwnedValue::array_from(leaves))]),
                    OwnedValue::array_from(vec![OwnedValue::array_from(vec![])]),
                ]),
            ),
            (String::new(), OwnedValue::object_from(vec![])),
        ]));
        for value in &values {
            for (jq, yq) in [
                (
                    value.to_json_for_reindex::<JqSemantics>(),
                    value.to_json_for_reindex_at_depth::<JqSemantics>(0),
                ),
                (
                    value.to_json_for_reindex::<YqSemantics>(),
                    value.to_json_for_reindex_at_depth::<YqSemantics>(0),
                ),
            ] {
                assert_eq!(jq.expect("shallow"), yq.expect("shallow"), "{value:?}");
            }
        }
        for depth in [MAX_VALUE_TREE_DEPTH - 1, MAX_VALUE_TREE_DEPTH] {
            let nest = linear_array_nest(depth);
            let new = nest.to_json_for_reindex::<JqSemantics>();
            let old = nest.to_json_for_reindex_at_depth::<JqSemantics>(0);
            match (new, old) {
                (Ok(a), Ok(b)) => assert_eq!(a, b),
                (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
                (a, b) => panic!("depth {depth}: {a:?} vs {b:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is the failure message for the assertion this test exists to make: the two serializers disagreeing on whether a nest is too deep (#3479)"
            }
        }
    }

    /// #6899: yq's JSON text for the text `08` depends on the number it is the literal of: the float
    /// a YAML document wrote (`8.0`, #6866) or the integer an explicit `!!int` forced (`8`). Every
    /// writer a yq JSON caller reaches asks with the repr, and the other conventions ignore it.
    #[test]
    fn yq_json_text_of_a_zero_padded_literal_follows_its_repr_6899() {
        let float = OwnedValue::NumberLiteral(NumberRepr::Float(8.0), "08".into());
        let int = OwnedValue::NumberLiteral(NumberRepr::Int(8), "08".into());
        let negative = OwnedValue::NumberLiteral(NumberRepr::Float(-9.0), "-09".into());
        let wide = OwnedValue::NumberLiteral(NumberRepr::Float(18.0), "0018".into());
        let kept = OwnedValue::NumberLiteral(NumberRepr::Int(7), "007".into());
        for (value, want) in [
            (&float, "8.0"),
            (&int, "8"),
            (&negative, "-9.0"),
            (&wide, "18.0"),
            (&kept, "7"),
        ] {
            assert_eq!(value.to_json_yq(), want, "{value:?}");
            assert_eq!(
                crate::jq::stream::owned_value_to_yq_json_string(value, 0),
                want,
                "{value:?}"
            );
        }
        // Every other convention keeps what it did: the spelling, or jq's reformatting of it.
        assert_eq!(crate::jq::stream::real_output_finite_literal(b"08"), "08");
        assert_eq!(float.to_json_jq_preserve(), "08");
        assert_eq!(int.to_json_jq_preserve(), "08");
    }

    /// #5549: the printer's text is written in one pass now; it must be the bytes the nested
    /// per-node form wrote, under each of the four conventions its callers pass (jq's printer,
    /// the input bridge, `--preserve-input`, yq), for every kind of leaf, for the depth marker
    /// jq's writer prints past [`JQ_MAX_PRINT_DEPTH`], and for the panic at the tree limit.
    ///
    /// #5594: the printer takes each number convention in its appending form, and the nested
    /// form keeps the `String` one, so the two forms of every convention are compared here too.
    #[test]
    fn printer_text_matches_the_nested_form_5549() {
        type Convention = (
            bool,
            fn(&[u8], bool) -> String,
            fn(&mut String, &str, bool),
            fn(f64) -> String,
            fn(bool) -> &'static str,
            fn(f64) -> String,
            fn(&mut String, f64),
        );
        let conventions: [Convention; 4] = [
            (
                true,
                |raw, _| format_number_jq_compat(raw),
                push_number_jq_compat,
                jq_bare_float_display,
                infinite_float_preview_text,
                printed_nan,
                push_printed_nan,
            ),
            (
                false,
                |raw, _| input_bridge_literal_text(raw),
                push_input_bridge_literal_text,
                jq_bare_float_display,
                overflow_literal_text,
                nan_instance_token,
                push_nan_instance_token,
            ),
            (
                true,
                |raw, _| crate::jq::stream::real_output_finite_literal(raw),
                crate::jq::stream::push_real_output_finite_literal,
                jq_bare_float_display,
                infinite_float_preview_text,
                printed_nan,
                push_printed_nan,
            ),
            (
                false,
                crate::jq::stream::yq_json_finite_literal,
                crate::jq::stream::push_yq_json_finite_literal,
                crate::yaml::format_float_yq,
                yq_infinite_float_json_text,
                printed_nan,
                push_printed_nan,
            ),
        ];
        let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());
        let leaves = vec![
            OwnedValue::Null,
            OwnedValue::Bool(true),
            OwnedValue::Bool(false),
            OwnedValue::Int(0),
            OwnedValue::Int(i64::MIN),
            OwnedValue::Int(i64::MAX),
            OwnedValue::Float(1.5),
            OwnedValue::Float(-0.0),
            OwnedValue::Float(1e300 * 1e300),
            OwnedValue::Float(-1e300 * 1e300),
            OwnedValue::Float(f64::NAN),
            literal("1"),
            literal("1.0"),
            literal("1e100"),
            literal("-0.0"),
            literal("1e400"),
            literal("0.0000001"),
            literal("100000000000000000000"),
            // #6899: the same text as a float (`08`, a document) and as an integer (`!!int 08`).
            OwnedValue::NumberLiteral(NumberRepr::Float(8.0), "08".into()),
            OwnedValue::NumberLiteral(NumberRepr::Int(8), "08".into()),
            // #5594: spellings the appending jq formatter copies (canonical) and ones it has to
            // hand to the formatter (a leading zero or `+`, no integer part, an exponent).
            literal("-12"),
            literal("0.50"),
            OwnedValue::NumberLiteral(NumberRepr::Int(7), "007".into()),
            OwnedValue::NumberLiteral(NumberRepr::Int(5), "+5".into()),
            OwnedValue::NumberLiteral(NumberRepr::Float(0.5), ".5".into()),
            OwnedValue::NumberLiteral(NumberRepr::Float(-7.5), "-007.5".into()),
            OwnedValue::NumberLiteral(NumberRepr::Float(1e2), "1E2".into()),
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".NaN".into()),
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), ".inf".into()),
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-.INF".into()),
            OwnedValue::String("".into()),
            OwnedValue::String("plain".into()),
            OwnedValue::String("q\"b\\s\n\r\t\u{8}\u{c}\u{1}\u{7f}é😀".into()),
        ];
        let mut values = leaves.clone();
        values.push(OwnedValue::array_from(leaves.clone()));
        values.push(OwnedValue::array_from(vec![]));
        values.push(OwnedValue::object_from(vec![]));
        values.push(OwnedValue::object_from(
            leaves
                .iter()
                .enumerate()
                .map(|(i, v)| (format!("k\"{i}\n"), v.clone()))
                .collect::<Vec<_>>(),
        ));
        values.push(OwnedValue::object_from([
            (
                "a".to_string(),
                OwnedValue::array_from(vec![
                    OwnedValue::object_from([("b".to_string(), OwnedValue::array_from(leaves))]),
                    OwnedValue::array_from(vec![OwnedValue::array_from(vec![])]),
                ]),
            ),
            (String::new(), OwnedValue::object_from(vec![])),
        ]));
        // Past jq's print depth the jq printers write the marker for the subtree and the
        // others keep writing; both must agree with the nested form on where that is.
        for depth in [
            JQ_MAX_PRINT_DEPTH - 1,
            JQ_MAX_PRINT_DEPTH,
            JQ_MAX_PRINT_DEPTH + 3,
        ] {
            values.push(linear_array_nest(depth));
        }
        for value in &values {
            for (jq_printer, finite, push_finite, float, infinite, nan, push_nan) in conventions {
                assert_eq!(
                    value.to_json_at_depth(0, jq_printer, push_finite, float, infinite, push_nan),
                    value.to_json_nested_at_depth(0, jq_printer, finite, float, infinite, nan),
                    "{value:?}"
                );
            }
        }
        // And from a nonzero depth, which is how the reindex bridge's fallback arrives.
        for (jq_printer, finite, push_finite, float, infinite, nan, push_nan) in conventions {
            let leaf = OwnedValue::Float(2.5);
            assert_eq!(
                leaf.to_json_at_depth(7, jq_printer, push_finite, float, infinite, push_nan),
                leaf.to_json_nested_at_depth(7, jq_printer, finite, float, infinite, nan)
            );
        }
        let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        for form in [false, true] {
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                if form {
                    over.to_json_nested_at_depth(
                        0,
                        false,
                        |raw, _| format_number_jq_compat(raw),
                        jq_bare_float_display,
                        infinite_float_preview_text,
                        printed_nan,
                    )
                } else {
                    over.to_json_at_depth(
                        0,
                        false,
                        push_number_jq_compat,
                        jq_bare_float_display,
                        infinite_float_preview_text,
                        push_printed_nan,
                    )
                }
            }));
            assert!(
                result.is_err(),
                "nested form: {form}; both forms panic at MAX_VALUE_TREE_DEPTH (#1005)"
            );
        }
    }

    /// #1005: `==` recurses through a private depth-tracked helper instead
    /// of delegating to `Vec`'s/`IndexMap`'s own `==` (which would silently
    /// reset the depth count every level) - confirm the guard actually
    /// fires through the `PartialEq` impl, not just when called directly.
    #[test]
    fn eq_panics_past_nesting_depth_limit_1005() {
        let under_a = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
        let under_b = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
        assert_eq!(under_a, under_b);

        let over_a = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        let over_b = linear_array_nest(MAX_VALUE_TREE_DEPTH);
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over_a == over_b));
        assert!(result.is_err(), "== should panic at MAX_VALUE_TREE_DEPTH");
    }

    /// #3212: jq 1.7.1 renders a plain decimal with decNumber's
    /// to-scientific-string rule, so an adjusted exponent below -6 prints in
    /// scientific notation, trailing zeros kept. Every row captured from
    /// `/usr/bin/jq` 1.7.1 as `echo <literal> | jq -c .`.
    #[test]
    fn plain_decimal_follows_decnumber_notation_3212() {
        for (literal, jq) in [
            ("0.0000001", "1E-7"),
            ("0.00000012", "1.2E-7"),
            ("-0.0000001", "-1E-7"),
            ("0.000000100", "1.00E-7"),
            ("0.0000000", "0E-7"),
            ("-0.0000000", "-0E-7"),
            ("0.0000001000", "1.000E-7"),
            ("00.0000001", "1E-7"),
            (".0000001", "1E-7"),
            ("0.00000000000000000000001", "1E-23"),
            ("0.000001", "0.000001"),
            ("0.0000010", "0.0000010"),
            ("0.000000", "0.000000"),
            ("0.0000100", "0.0000100"),
            ("1.0000001", "1.0000001"),
            ("10.0000001", "10.0000001"),
            ("0.10", "0.10"),
        ] {
            assert_eq!(format_number_jq_compat(literal.as_bytes()), jq, "{literal}");
        }
        // Long enough that no `f64` could hold the exponent's context.
        let long = format!("0.{}1", "0".repeat(200_000));
        assert_eq!(format_number_jq_compat(long.as_bytes()), "1E-200001");
    }

    /// #2206: the fast-path predicate must agree with the formatter it
    /// predicts, on every spelling either of them has an opinion about.
    ///
    /// `is_jq_canonical_number` restates part of
    /// `format_number_jq_compat`'s rules so a writer can skip its
    /// allocation. That is the "duplicated predicates diverge silently"
    /// shape `CLAUDE.md` warns about (#106), and the divergence here would
    /// be *silent wrong output* -- a number echoed verbatim that jq would
    /// have reformatted. This asserts the exact contract the fast path
    /// relies on: `true` implies the formatter is the identity.
    ///
    /// The reverse is deliberately not asserted. The predicate is allowed
    /// to be conservative (say `false` where the formatter happens to be
    /// the identity anyway); that only costs an allocation, never
    /// correctness. Rows below marked `conservative` are exactly those.
    #[test]
    fn is_jq_canonical_number_agrees_with_the_formatter_2206() {
        let corpus = [
            // plain canonical spellings -- the case the fast path exists for
            "0",
            "1",
            "42",
            "-7",
            "1000",
            "0.5",
            "-0.25",
            "12.345",
            "0.10",
            "-0",
            "123456789012345678",
            "9.999",
            // not canonical: the formatter rewrites these
            "007",
            "+7",
            "-007",
            "0007.5",
            ".5",
            "-.5",
            "00",
            "+0.5",
            // decNumber's adjusted-exponent boundary for a plain decimal
            // (#3212): `0.000001`/`0.000000` stay plain, one more zero goes
            // scientific
            "0.000001",
            "0.0000010",
            "0.000000",
            "0.0000001",
            "0.00000012",
            "-0.0000001",
            "0.000000100",
            "0.0000000",
            "-0.0000000",
            "10.0000001",
            // exponent forms: the formatter has its own path for these
            "1e100",
            "1E5",
            "1e-3",
            "-2.5e+10",
            "1E+100",
            // degenerate / lenient spellings the scanner can still hand
            // over. `1.`/`01.` are the ones that matter most: the formatter
            // is the *identity* on them, so a predicate checked only against
            // it would call them canonical -- but jq prints `1`, because the
            // writer's real fallback for an RFC-invalid span is
            // `from_number_bytes`, not the formatter. That is the bug the
            // first version of this fix shipped.
            "",
            "1.",
            "01.",
            "-1.",
            "1.2.3",
            "-",
            "abc",
        ];
        for raw in corpus {
            let bytes = raw.as_bytes();
            let claims_canonical = is_jq_canonical_number(bytes);
            // The writer runs the predicate *ahead* of its
            // `is_valid_number` gate, so "claims canonical" must imply
            // "is a valid number" -- otherwise a scanner-lenient span
            // (`1.`, `007`, `.5`, `1.2.3`) would be echoed verbatim where
            // jq reformats it. This is the half the first version of this
            // fix got wrong (`{"a":1.}` printed `1.`), so assert it
            // directly rather than letting the skip below hide it.
            assert!(
                !claims_canonical || crate::json::validate::is_valid_number(bytes),
                "is_jq_canonical_number({raw:?}) accepted a span \
                 `is_valid_number` rejects -- the writer would echo it \
                 verbatim, ahead of the fallback that sanitizes it"
            );
            // Beyond that implication the formatter has no opinion worth
            // comparing on an invalid span: it is the identity on `1.`,
            // while the writer's actual fallback (`from_number_bytes`)
            // renders `1`.
            if !crate::json::validate::is_valid_number(bytes) {
                continue;
            }
            let formatted = format_number_jq_compat(bytes);
            if claims_canonical {
                assert_eq!(
                    formatted, raw,
                    "is_jq_canonical_number({raw:?}) said the formatter is the \
                     identity, but it returned {formatted:?} -- the fast path \
                     would emit {raw:?} where jq prints {formatted:?}"
                );
            }
        }
    }

    /// The predicate must actually fire on ordinary numbers, or #2206's
    /// fast path is dead code that still passes the agreement test above.
    #[test]
    fn is_jq_canonical_number_accepts_ordinary_spellings_2206() {
        for raw in ["0", "1", "42", "-7", "0.5", "-0.25", "12.345", "0.10"] {
            assert!(
                is_jq_canonical_number(raw.as_bytes()),
                "{raw:?} is jq-canonical and must take the allocation-free path"
            );
        }
        for raw in ["007", "+7", ".5", "1e100", "1E+100"] {
            assert!(
                !is_jq_canonical_number(raw.as_bytes()),
                "{raw:?} is reformatted by jq and must not take the fast path"
            );
        }
    }

    // -- #1360: structural identity vs jq value equality ------------------

    /// The four places `identical` must be *stricter* than `==`, which is
    /// the whole reason it exists: each of these pairs is jq-equal and does
    /// not render the same way.
    #[test]
    fn identical_is_stricter_than_jq_equality_1360() {
        let looser = [
            // NaN is the case that motivated this: `==` says it differs from
            // itself, so an anchored `.nan` reported a divergence that never
            // happened.
            (
                OwnedValue::Float(f64::NAN),
                OwnedValue::Float(f64::NAN),
                true,
            ),
            // ...and these are jq-equal but render differently.
            (OwnedValue::Float(-0.0), OwnedValue::Float(0.0), false),
            (OwnedValue::Int(1), OwnedValue::Float(1.0), false),
            (
                OwnedValue::Int(1),
                OwnedValue::NumberLiteral(NumberRepr::Int(1), "1".into()),
                false,
            ),
        ];
        for (a, b, want) in looser {
            assert_eq!(
                a.identical(&b),
                want,
                "identical({a:?}, {b:?}) should be {want}"
            );
        }

        // The `==` answers these differ from, stated explicitly so a change
        // to either rule shows up here.
        assert_ne!(OwnedValue::Float(f64::NAN), OwnedValue::Float(f64::NAN));
        assert_eq!(OwnedValue::Float(-0.0), OwnedValue::Float(0.0));
        assert_eq!(OwnedValue::Int(1), OwnedValue::Float(1.0));
    }

    /// A `NumberLiteral` keeps its own source spelling, so two that parse to
    /// the same number are not identical unless the text matches too.
    #[test]
    fn identical_compares_number_literal_spelling_1360() {
        let lit = |r, t: &str| OwnedValue::NumberLiteral(r, t.into());
        assert!(lit(NumberRepr::Float(1.0), "1.0").identical(&lit(NumberRepr::Float(1.0), "1.0")));
        assert!(!lit(NumberRepr::Float(1.0), "1.0").identical(&lit(NumberRepr::Float(1.0), "1.00")));
        assert!(!lit(NumberRepr::Int(1), "1").identical(&lit(NumberRepr::Float(1.0), "1.0")));
        // NaN inside a literal repr is still reflexive under bit equality.
        assert!(lit(NumberRepr::Float(f64::NAN), ".nan")
            .identical(&lit(NumberRepr::Float(f64::NAN), ".nan")));
    }

    /// Containers recurse, and objects compare key **order** too: the emitter
    /// writes fields in order, so two orderings do not render identically
    /// even though jq considers them equal.
    #[test]
    fn identical_recurses_and_respects_key_order_1360() {
        let nan_arr = || OwnedValue::array_from(vec![OwnedValue::Float(f64::NAN)]);
        assert!(nan_arr().identical(&nan_arr()));
        assert_ne!(nan_arr(), nan_arr(), "jq equality still says otherwise");

        let obj = |pairs: &[(&str, i64)]| {
            OwnedValue::Object(
                pairs
                    .iter()
                    .map(|(k, v)| ((*k).to_string(), OwnedValue::Int(*v)))
                    .collect(),
            )
        };
        assert!(obj(&[("a", 1), ("b", 2)]).identical(&obj(&[("a", 1), ("b", 2)])));
        assert!(!obj(&[("a", 1), ("b", 2)]).identical(&obj(&[("b", 2), ("a", 1)])));
        // IndexMap equality is order-independent, so `==` disagrees here.
        assert_eq!(obj(&[("a", 1), ("b", 2)]), obj(&[("b", 2), ("a", 1)]));
        // Length and key names still matter.
        assert!(!obj(&[("a", 1)]).identical(&obj(&[("a", 1), ("b", 2)])));
        assert!(!obj(&[("a", 1)]).identical(&obj(&[("z", 1)])));
    }

    /// Every ordinary value is identical to itself -- the property the gate
    /// actually relies on, and the one `==` broke for NaN.
    #[test]
    fn identical_is_reflexive_for_every_variant_1360() {
        for v in [
            OwnedValue::Null,
            OwnedValue::Bool(true),
            OwnedValue::Bool(false),
            OwnedValue::Int(0),
            OwnedValue::Int(-7),
            OwnedValue::Float(0.0),
            OwnedValue::Float(-0.0),
            OwnedValue::Float(f64::INFINITY),
            OwnedValue::Float(f64::NEG_INFINITY),
            OwnedValue::Float(f64::NAN),
            OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".nan".into()),
            OwnedValue::String(String::new().into()),
            OwnedValue::String("s".into()),
            OwnedValue::array(),
            OwnedValue::Object(indexmap::IndexMap::new().into()),
        ] {
            assert!(v.identical(&v), "not reflexive: {v:?}");
        }
    }

    /// Levels deep enough that one native frame of drop glue per level
    /// overflows the 2 MiB stack a test thread gets, in a debug build.
    const DEEP_5782: usize = 400_000;

    fn nest_object_5782(depth: usize) -> OwnedValue {
        let mut value = OwnedValue::Object(ObjectMap::new());
        for _ in 0..depth {
            value = OwnedValue::object_from([("a".to_string(), value)]);
        }
        value
    }

    /// Dropping a unique array, object, or alternating chain of them is
    /// iterative: a recursive drop glue overflows this thread's stack
    /// (#5782).
    #[test]
    fn dropping_a_deep_unique_value_does_not_overflow_the_stack_5782() {
        drop(linear_array_nest(DEEP_5782));
        drop(nest_object_5782(DEEP_5782));
        let mut value = OwnedValue::Null;
        for level in 0..DEEP_5782 {
            value = if level % 2 == 0 {
                OwnedValue::array_from(vec![OwnedValue::Int(1), value, OwnedValue::Null])
            } else {
                OwnedValue::object_from([
                    ("x".to_string(), OwnedValue::Bool(true)),
                    ("a".to_string(), value),
                ])
            };
        }
        drop(value);
    }

    /// A repeated key's earlier entries (the shadows, yq mode) hold values
    /// too, and the teardown reaches them: here every level of the chain is
    /// held *only* by the shadow of its parent's repeated key.
    #[test]
    fn dropping_a_deep_chain_held_by_shadows_does_not_overflow_5782() {
        let mut value = OwnedValue::Null;
        for _ in 0..DEEP_5782 {
            let mut map = ObjectMap::new();
            map.insert("k".to_string(), value);
            map.push_occurrence("k".to_string(), OwnedValue::Null);
            value = OwnedValue::Object(map);
        }
        assert_eq!(
            value.as_object_mut().expect("an object").occurrence_len(),
            2
        );
        drop(value);
    }

    /// A handle that shares its storage only decrements: the last handle
    /// still sees every level, and tears the chain down when it goes.
    #[test]
    fn dropping_one_of_two_handles_leaves_the_deep_value_intact_5782() {
        let first = linear_array_nest(DEEP_5782);
        let second = first.clone();
        drop(first);
        let mut depth = 0usize;
        let mut cursor = &second;
        while let OwnedValue::Array(items) = cursor {
            let Some(next) = items.first() else { break };
            depth += 1;
            cursor = next;
        }
        assert_eq!(depth, DEEP_5782);
        drop(second);
    }

    /// An element type that opts out of the iterative teardown, as `JqValue`
    /// does: the container's `Drop` is a no-op for it and every provided
    /// `Teardown` method answers "nothing to do".
    struct Plain;

    impl Teardown for Plain {}

    #[test]
    fn an_element_type_without_the_teardown_leaves_the_default_methods_inert_5782() {
        let mut plain = Plain;
        let mut parent = None;
        assert!(!plain.is_unique_container());
        assert!(!plain.is_nonempty_container());
        assert!(matches!(
            plain.teardown_step(&mut parent),
            TeardownStep::Done
        ));
        assert!(plain.teardown_pop_parent().is_none());
        drop(ArrayOf::from(vec![Plain, Plain]));
    }

    /// The teardown's own entry points decline what they do not own: a
    /// scalar has no children, and a shared array's elements are left to the
    /// handle that still holds them.
    #[test]
    fn detaching_a_scalar_or_a_shared_array_changes_nothing_5782() {
        let mut parent = None;
        let mut scalar = OwnedValue::Int(1);
        assert!(!scalar.is_unique_container());
        assert!(matches!(
            scalar.teardown_step(&mut parent),
            TeardownStep::Done
        ));
        assert!(scalar.teardown_pop_parent().is_none());
        assert_eq!(scalar, OwnedValue::Int(1));

        let mut first = ArrayVec::from(vec![linear_array_nest(2)]);
        let second = first.clone();
        assert!(matches!(
            first.teardown_step(&mut parent),
            TeardownStep::Done
        ));
        assert!(first.teardown_pop_parent().is_none());
        assert_eq!(first, second);
    }

    /// Two handles on the same child at every level (`[S, S]`): whichever
    /// is released first only decrements, and the last one must still be
    /// torn down iteratively rather than by the glue.
    #[test]
    fn dropping_a_diamond_of_shared_children_does_not_overflow_5782() {
        let mut array = OwnedValue::Null;
        let mut object = OwnedValue::Null;
        for _ in 0..DEEP_5782 {
            array = OwnedValue::array_from(vec![array.clone(), array]);
            object = OwnedValue::object_from([
                ("a".to_string(), object.clone()),
                ("b".to_string(), object),
            ]);
        }
        drop(array);
        drop(object);
    }

    /// Stepping a unique container with a single unique container child
    /// tail-calls into that child and leaves the container empty, side list
    /// included, so its own drop returns at once instead of scanning scalars
    /// a second time.
    #[test]
    fn detaching_children_leaves_a_unique_container_empty_5782() {
        let mut parent = None;
        let mut array = OwnedValue::array_from(vec![
            OwnedValue::Int(1),
            linear_array_nest(2),
            OwnedValue::array(),
        ]);
        assert!(
            matches!(array.teardown_step(&mut parent), TeardownStep::Tail(_)),
            "single unique non-empty container child tail-calls"
        );
        assert_eq!(array, OwnedValue::array());

        let mut map = ObjectMap::new();
        map.insert("k".to_string(), nest_object_5782(2));
        map.push_occurrence("k".to_string(), OwnedValue::Int(2));
        let mut object = OwnedValue::Object(map);
        assert!(matches!(
            object.teardown_step(&mut parent),
            TeardownStep::Tail(_)
        ));
        let map = object.as_object_mut().expect("an object");
        assert!(!map.has_entries(), "map and side list both dropped");
    }

    /// The drop-depth count is given back however a drop ends: within the
    /// limit, past it in iterative teardown, or started with every level
    /// already taken, when the whole value tears down iteratively from its
    /// root.
    #[test]
    #[cfg(feature = "std")]
    fn the_drop_depth_count_is_restored_after_every_drop_5782() {
        assert_eq!(drop_depth::current(), 0);
        drop(linear_array_nest(drop_depth::LIMIT as usize - 1));
        drop(linear_array_nest(DEEP_5782));
        drop(nest_object_5782(DEEP_5782));
        assert_eq!(drop_depth::current(), 0);

        let mut held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
        assert_eq!(held.len(), drop_depth::LIMIT as usize);
        drop(linear_array_nest(DEEP_5782));
        drop(nest_object_5782(DEEP_5782));
        assert_eq!(drop_depth::current(), drop_depth::LIMIT);
        while let Some(level) = held.pop() {
            drop(level);
        }
        assert_eq!(drop_depth::current(), 0);
    }

    /// An array of many deep chains is torn down without a per-level frame
    /// and without losing track of any of them.
    #[test]
    fn dropping_a_wide_array_of_deep_values_does_not_overflow_5782() {
        let chains: Vec<OwnedValue> = (0..64).map(|_| linear_array_nest(DEEP_5782 / 16)).collect();
        drop(OwnedValue::array_from(chains));
    }

    /// The by-value conversions still hand back every element after the
    /// wrapper gained a `Drop`.
    #[test]
    fn by_value_conversions_still_move_the_contents_out_5782() {
        let items = ArrayVec::from(vec![OwnedValue::Int(1), linear_array_nest(3)]);
        let vec = items.into_vec();
        assert_eq!(vec.len(), 2);

        let map = ObjectMap::from(indexmap::IndexMap::from([(
            "a".to_string(),
            nest_object_5782(3),
        )]));
        let entries: Vec<_> = map.into_iter().collect();
        assert_eq!(entries.len(), 1);
    }

    /// Deep branching spines (`[[$x], .]`, `[., [$x]]`, `[[$x], ., [$x]]`,
    /// objects, large indexed objects, shadows, wide arrays, balanced trees,
    /// windows, and shared DAGs) tear down iteratively without allocating a
    /// heap worklist and without leaking any leaf (#8129).
    #[test]
    fn dropping_deep_branching_trees_releases_every_leaf_without_overflow_8129() {
        let sentinel = OwnedValue::array_from(vec![OwnedValue::Int(0)]);
        let leaf = || OwnedValue::array_from(vec![sentinel.clone()]);
        let handles = || match &sentinel {
            OwnedValue::Array(arr) => arr.handles(),
            _ => unreachable!(),
        };

        // Right-leaning (`[[leaf], .]`), left-leaning (`[., [leaf]]`),
        // middle (`[[leaf], ., [leaf]]`), and alternating container spines.
        let mut right = OwnedValue::Null;
        let mut left = OwnedValue::Null;
        let mut middle = OwnedValue::Null;
        let mut alternating = OwnedValue::Null;
        for level in 0..DEEP_5782 {
            right = OwnedValue::array_from(vec![leaf(), right]);
            left = OwnedValue::array_from(vec![left, leaf()]);
            middle = OwnedValue::array_from(vec![leaf(), middle, leaf()]);
            alternating = if level % 2 == 0 {
                OwnedValue::array_from(vec![leaf(), alternating])
            } else {
                OwnedValue::array_from(vec![alternating, leaf()])
            };
        }
        drop(right);
        drop(left);
        drop(middle);
        drop(alternating);
        assert_eq!(handles(), 1, "every array-spine leaf was released");

        // Deep object spines (right-leaning, left-leaning, large >16 fields).
        let mut obj_right = OwnedValue::Null;
        let mut obj_left = OwnedValue::Null;
        for _ in 0..DEEP_5782 {
            obj_right =
                OwnedValue::object_from([("a".to_string(), leaf()), ("b".to_string(), obj_right)]);
            obj_left =
                OwnedValue::object_from([("a".to_string(), obj_left), ("b".to_string(), leaf())]);
        }
        drop(obj_right);
        drop(obj_left);
        assert_eq!(handles(), 1, "every small-object-spine leaf was released");

        let mut large_obj = OwnedValue::Null;
        for _ in 0..4_000 {
            let mut map = ObjectMap::new();
            for i in 0..=field_map::SMALL_FIELDS {
                map.insert(format!("k{i}"), OwnedValue::Int(i as i64));
            }
            map.insert("leaf".to_string(), leaf());
            map.insert("next".to_string(), large_obj);
            large_obj = OwnedValue::Object(map);
        }
        drop(large_obj);
        assert_eq!(handles(), 1, "every large-object-spine leaf was released");

        // Deep object spine carrying multiple container shadows AND a container map entry.
        let mut shadowed = OwnedValue::Null;
        for _ in 0..20_000 {
            let mut map = ObjectMap::new();
            map.insert("k".to_string(), leaf());
            map.push_occurrence("k".to_string(), shadowed);
            map.push_occurrence("k".to_string(), leaf());
            shadowed = OwnedValue::Object(map);
        }
        drop(shadowed);
        assert_eq!(handles(), 1, "every shadowed-object leaf was released");

        // Wide array of containers and a balanced binary tree past `drop_depth::LIMIT`.
        let wide: Vec<OwnedValue> = (0..50_000).map(|_| leaf()).collect();
        let mut nested_wide = OwnedValue::array_from(wide);
        fn make_balanced(depth: usize, leaf: &impl Fn() -> OwnedValue) -> OwnedValue {
            if depth == 0 {
                leaf()
            } else {
                OwnedValue::array_from(vec![
                    make_balanced(depth - 1, leaf),
                    make_balanced(depth - 1, leaf),
                ])
            }
        }
        let mut nested_balanced = make_balanced(13, &leaf);
        for _ in 0..300 {
            nested_wide = OwnedValue::array_from(vec![nested_wide]);
            nested_balanced = OwnedValue::array_from(vec![nested_balanced]);
        }
        drop(nested_wide);
        drop(nested_balanced);
        assert_eq!(
            handles(),
            1,
            "every wide-array and balanced-tree leaf was released"
        );

        // Sliced array windows whose hidden elements outside the window hold deep unique chains.
        let mut windowed = OwnedValue::Null;
        for _ in 0..4_000 {
            let arr = ArrayVec::from(vec![leaf(), windowed, leaf()]).slice(1..2);
            windowed = OwnedValue::Array(arr);
        }
        drop(windowed);
        assert_eq!(handles(), 1, "every hidden window element was released");

        // Shared DAGs where a trailing non-unique handle releases its refcount
        // and leaves an earlier sibling (or a descendant) as the last owner.
        let mut dag = OwnedValue::Null;
        for _ in 0..4_000 {
            let shared = OwnedValue::array_from(vec![leaf(), dag]);
            dag = OwnedValue::array_from(vec![shared.clone(), shared, leaf()]);
        }
        drop(dag);

        let mut cross = OwnedValue::Null;
        for _ in 0..4_000 {
            let shared = OwnedValue::array_from(vec![leaf(), cross]);
            let child = OwnedValue::array_from(vec![shared.clone()]);
            cross = OwnedValue::array_from(vec![shared, child]);
        }
        drop(cross);
        assert_eq!(handles(), 1, "every shared-DAG leaf was released");

        // Deep chain where each outer object shares its `shadows` side list
        // with the previous object stored inside its own `map` (`outer = prev.clone();
        // outer.insert("k", prev)`). Releasing the shared `shadows` handle up
        // front in `ObjectMapOf::tear_down_cold` ensures `prev` becomes the
        // last owner and tears the chain down iteratively instead of leaving
        // `outer.shadows` unique for recursive field drop glue.
        let build_shared_shadows_chain = |depth: usize| {
            let mut prev = ObjectMap::new();
            prev.insert("s".to_string(), leaf());
            prev.push_occurrence("s".to_string(), OwnedValue::Int(0));
            for _ in 0..depth {
                let mut outer = prev.clone();
                outer.insert("k".to_string(), OwnedValue::Object(prev));
                prev = outer;
            }
            OwnedValue::Object(prev)
        };
        drop(build_shared_shadows_chain(10_000));
        // Also with alternating fresh shadows so `outer.shadows` holds the deep
        // previous object while shared with `prev` inside `outer.map` (hits
        // `ObjectMapOf::tear_down_cold` directly on a root past `drop_depth::LIMIT`).
        let build_nested_shared_shadows = |depth: usize| {
            let mut prev = ObjectMap::new();
            prev.insert("s".to_string(), leaf());
            prev.push_occurrence("s".to_string(), OwnedValue::Int(0));
            for _ in 0..depth {
                let mut next = ObjectMap::new();
                next.insert("s".to_string(), OwnedValue::Object(prev));
                next.push_occurrence("s".to_string(), leaf());
                let mut outer = next.clone();
                outer.insert("k".to_string(), OwnedValue::Object(next));
                prev = outer;
            }
            OwnedValue::Object(prev)
        };
        drop(build_nested_shared_shadows(10_000));
        #[cfg(feature = "std")]
        {
            let held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
            drop(build_nested_shared_shadows(10_000));
            drop(held);
        }
        assert_eq!(handles(), 1, "every shared-shadows-chain leaf was released");
    }

    /// Intrusive parent links store the parent in the slot just vacated by the
    /// popped child without growing storage capacity, and handle every
    /// `ObjectMap` combination of unique/shared map and shadows (#8129).
    #[test]
    fn teardown_step_reuses_vacated_slots_without_reallocating_8129() {
        let leaf = || OwnedValue::array_from(vec![OwnedValue::Int(1)]);

        // Exact-capacity 2-element array: storing `parent` in the vacated slot
        // must not reallocate its block.
        let arr = ArrayVec::from_array([leaf(), leaf()]);
        let cap_before = arr.storage_capacity();
        let mut parent = Some(OwnedValue::array_from(vec![OwnedValue::Int(99)]));
        let mut val = OwnedValue::Array(arr);
        assert!(val.is_nonempty_container());
        assert!(matches!(
            val.teardown_step(&mut parent),
            TeardownStep::Descend(_)
        ));
        assert!(parent.is_none(), "parent link was stored in the array");
        let cap_after = match &val {
            OwnedValue::Array(arr) => arr.storage_capacity(),
            _ => unreachable!(),
        };
        assert_eq!(cap_after, cap_before, "storing parent did not reallocate");
        let popped = val.teardown_pop_parent().expect("stored parent");
        assert_eq!(popped, OwnedValue::array_from(vec![OwnedValue::Int(99)]));
        assert!(matches!(
            val.teardown_step(&mut parent),
            TeardownStep::Tail(_)
        ));

        // Array with only scalars returns `Done`.
        let mut scalars = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Null]);
        assert!(matches!(
            scalars.teardown_step(&mut parent),
            TeardownStep::Done
        ));

        // Object with unique shadows (1 unique shadow + trailing Live) and
        // unique map (1 unique entry): with `parent = Some`, the shadow list
        // keeps `parent` and `teardown_pop_parent` pops it and clears shadows;
        // with `parent = None`, shadows are cleared immediately.
        let make_shadowed = || {
            let mut map = ObjectMap::new();
            map.insert("k".to_string(), leaf());
            map.push_occurrence("k".to_string(), leaf());
            OwnedValue::Object(map)
        };
        let mut obj_with_parent = make_shadowed();
        assert!(obj_with_parent.is_nonempty_container());
        let mut p = Some(leaf());
        assert!(matches!(
            obj_with_parent.teardown_step(&mut p),
            TeardownStep::Descend(_)
        ));
        assert!(p.is_none());
        assert!(obj_with_parent.teardown_pop_parent().is_some());
        assert!(matches!(
            obj_with_parent.teardown_step(&mut p),
            TeardownStep::Tail(_)
        ));

        let mut obj_no_parent = make_shadowed();
        let mut none = None;
        assert!(matches!(
            obj_no_parent.teardown_step(&mut none),
            TeardownStep::Descend(_)
        ));
        assert!(matches!(
            obj_no_parent.teardown_step(&mut none),
            TeardownStep::Tail(_)
        ));

        // Object with unique shadows and a *shared* map (`collapse` on a clone
        // releases its shadow handle while keeping the map shared): tail-calls
        // into the shadow and leaves the shared map untouched.
        let mut uniq_shadow_shared_map = ObjectMap::new();
        uniq_shadow_shared_map.insert("k".to_string(), leaf());
        uniq_shadow_shared_map.push_occurrence("k".to_string(), leaf());
        let mut collapsed = uniq_shadow_shared_map.clone();
        collapsed.collapse();
        let mut obj_us_sm = OwnedValue::Object(uniq_shadow_shared_map);
        assert!(matches!(
            obj_us_sm.teardown_step(&mut none),
            TeardownStep::Tail(_)
        ));
        drop(obj_us_sm);
        assert_eq!(collapsed.get("k"), Some(&leaf()));
        drop(collapsed);

        // Object with *shared* shadows and a unique map (`get_mut` on a clone
        // unshares the map while keeping shadows shared): drops the shared
        // shadow handle up front and steps the unique map.
        let mut base = ObjectMap::new();
        base.insert("k".to_string(), leaf());
        base.push_occurrence("k".to_string(), leaf());
        let mut shared_shadow_uniq_map = base.clone();
        *shared_shadow_uniq_map.get_mut("k").expect("k") = leaf();
        let mut obj_ss_um = OwnedValue::Object(shared_shadow_uniq_map);
        assert!(matches!(
            obj_ss_um.teardown_step(&mut none),
            TeardownStep::Tail(_)
        ));
        drop(obj_ss_um);
        drop(base);

        // Object with non-unique shadow + unique map entry: drains shadows and
        // steps into map.
        let mut map2 = ObjectMap::new();
        map2.insert("k".to_string(), OwnedValue::Int(1));
        map2.push_occurrence("k".to_string(), leaf());
        let mut obj2 = OwnedValue::Object(map2);
        assert!(matches!(
            obj2.teardown_step(&mut none),
            TeardownStep::Tail(_)
        ));

        // Object with multiple unique shadows + `parent = Some` (leaves
        // `shadows` non-empty after `teardown_pop_parent`).
        let mut map3 = ObjectMap::new();
        map3.insert("k".to_string(), leaf());
        map3.push_occurrence("k".to_string(), leaf());
        map3.push_occurrence("k".to_string(), OwnedValue::Int(0));
        let mut obj3 = OwnedValue::Object(map3);
        let mut p3 = Some(leaf());
        assert!(matches!(
            obj3.teardown_step(&mut p3),
            TeardownStep::Descend(_)
        ));
        assert!(obj3.teardown_pop_parent().is_some());
        drop(obj3);

        // Object with a scalar shadow *before* a unique shadow (so
        // `pop_trailing_non_unique_shadows` pops `Int(5)` and stops at the
        // earlier unique `leaf()`).
        let mut map4 = ObjectMap::new();
        map4.insert("k".to_string(), leaf());
        map4.push_occurrence("k".to_string(), OwnedValue::Int(5));
        map4.push_occurrence("k".to_string(), leaf());
        map4.push_occurrence("k".to_string(), leaf());
        let mut obj4 = OwnedValue::Object(map4);
        assert!(matches!(
            obj4.teardown_step(&mut none),
            TeardownStep::Descend(_)
        ));
        drop(obj4);

        // Fully shared object returns `Done` / `None`, and unique scalar-only
        // object returns `Done`; `teardown_pop_parent` on a `Live`-topped
        // shadow order returns `None`.
        let mut map5 = ObjectMap::new();
        map5.insert("a".to_string(), OwnedValue::Int(1));
        map5.push_occurrence("a".to_string(), OwnedValue::Int(2));
        let map5_clone = map5.clone();
        let mut shared_obj = OwnedValue::Object(map5);
        assert!(matches!(
            shared_obj.teardown_step(&mut none),
            TeardownStep::Done
        ));
        assert!(shared_obj.teardown_pop_parent().is_none());
        drop(shared_obj);
        let mut live_top = OwnedValue::Object(map5_clone);
        assert!(live_top.teardown_pop_parent().is_none());
        assert!(matches!(
            live_top.teardown_step(&mut none),
            TeardownStep::Done
        ));
        assert!(!OwnedValue::Int(0).is_nonempty_container());

        // Root `ObjectMapOf::tear_down_cold` with both shadows and map entries
        // (unique and scalar) forced past `drop_depth::LIMIT`.
        #[cfg(feature = "std")]
        {
            let held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
            let mut root_map = ObjectMap::new();
            root_map.insert("a".to_string(), leaf());
            root_map.push_occurrence("a".to_string(), OwnedValue::Int(1));
            root_map.push_occurrence("a".to_string(), leaf());
            root_map.insert("b".to_string(), OwnedValue::Int(2));
            root_map.insert("c".to_string(), leaf());
            drop(root_map);
            let root_arr = ArrayVec::from(vec![OwnedValue::Int(1), leaf(), OwnedValue::Null]);
            drop(root_arr);
            drop(held);
        }
    }

    /// Releasing a container releases each handle it holds exactly once, on
    /// every path its `Drop` takes since it releases its own `ManuallyDrop`
    /// storage (#5868): a probe held both here and inside the container is
    /// unshared again once the container is gone, and still shared while
    /// another handle on the container remains.
    #[test]
    fn every_container_release_releases_its_children_once_5868() {
        fn probe() -> OwnedValue {
            OwnedValue::array_from(vec![OwnedValue::Int(1)])
        }
        fn shared(value: &OwnedValue) -> bool {
            match value {
                OwnedValue::Array(items) => items.is_shared(),
                _ => unreachable!("the probe is an array"),
            }
        }
        let wrap_array = |p: &OwnedValue| OwnedValue::array_from(vec![p.clone(), OwnedValue::Null]);
        let wrap_object = |p: &OwnedValue| {
            let mut map = ObjectMap::new();
            map.insert("k".to_string(), p.clone());
            // The earlier entry of a repeated key holds the probe too.
            map.push_occurrence("k".to_string(), p.clone());
            OwnedValue::Object(map)
        };
        // `q` is a second outside handle, so the count is pinned exactly: a
        // leak leaves `p` shared after `q` goes, and a double release
        // unshares it while `q` is still alive.
        let check = |wrap: &dyn Fn(&OwnedValue) -> OwnedValue| {
            let p = probe();
            let q = p.clone();
            drop(wrap(&p));
            assert!(shared(&p), "a unique container released its children once");
            drop(q);
            assert!(!shared(&p), "a unique container released its children");

            let q = p.clone();
            let first = wrap(&p);
            let second = first.clone();
            drop(first);
            drop(q);
            assert!(shared(&p), "a shared handle only decrements");
            let q = p.clone();
            drop(second);
            assert!(shared(&p), "the last handle released its children once");
            drop(q);
            assert!(!shared(&p), "the last handle released its children");
        };
        check(&wrap_array);
        check(&wrap_object);

        // Past the depth limit the container is torn down iteratively in place
        // and then released, empty.
        #[cfg(feature = "std")]
        {
            let mut held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
            check(&wrap_array);
            check(&wrap_object);
            // Innermost level first, so the count unwinds back to zero.
            while let Some(level) = held.pop() {
                drop(level);
            }
            assert_eq!(drop_depth::current(), 0);
        }
        drop(OwnedValue::array());
        drop(OwnedValue::Object(ObjectMap::new()));
    }
}

/// [`ArrayOf`] as a window on shared storage (#6659, ADR-0029): `slice` follows
/// `jvp_array_slice`, `ptr_eq` is `jv_identical`, and every way of changing or consuming a window
/// keeps its elements and its invariant.
#[cfg(test)]
mod array_window_tests_6659 {
    use super::*;
    use alloc::rc::Rc;
    use alloc::vec;
    use core::cell::Cell;

    fn ints(range: core::ops::Range<i64>) -> ArrayVec {
        range.map(OwnedValue::Int).collect()
    }

    fn values(items: &[OwnedValue]) -> Vec<i64> {
        items
            .iter()
            .map(|v| v.as_i64().expect("an integer"))
            .collect()
    }

    #[test]
    fn a_slice_is_a_view_and_its_identity_is_jqs() {
        let a = ints(0..5);
        let s = a.slice(1..3);
        assert_eq!(values(&s), [1, 2]);
        assert!(
            a.is_shared(),
            "a view shares the storage, it does not copy it"
        );
        // `jv_identical`: the same range of the same storage is one node, any other is not.
        assert!(s.ptr_eq(&a.slice(1..3)));
        assert!(!s.ptr_eq(&a.slice(1..4)));
        assert!(!s.ptr_eq(&a.slice(0..2)));
        assert!(!s.ptr_eq(&a));
        // The whole window is the array itself; an empty range is a fresh `[]`.
        assert!(a.slice(0..5).ptr_eq(&a));
        assert!(s.slice(0..2).ptr_eq(&s));
        let empty = a.slice(2..2);
        assert!(empty.is_empty());
        assert!(!empty.ptr_eq(&a.slice(2..2)));
        // A slice of a slice is the view of the combined range.
        assert!(s.slice(1..2).ptr_eq(&a.slice(2..3)));
        assert_eq!(values(&s.slice(1..2)), [2]);
    }

    #[test]
    fn a_range_starting_past_jqs_16_bit_offset_is_a_fresh_copy() {
        let len = JQ_SLICE_OFFSET_LIMIT as i64 + 10;
        let a = ints(0..len);
        let below = JQ_SLICE_OFFSET_LIMIT - 1;
        let view = a.slice(below..a.len());
        assert!(
            view.ptr_eq(&a.slice(below..a.len())),
            "offset 65,535 is still a view"
        );
        let at = a.slice(JQ_SLICE_OFFSET_LIMIT..a.len());
        assert_eq!(values(&at), (len - 10..len).collect::<Vec<_>>());
        assert!(
            !at.ptr_eq(&a.slice(JQ_SLICE_OFFSET_LIMIT..a.len())),
            "jq copies a range at offset 65,536, so each is its own node"
        );
        // The offset accumulates over a slice of a slice, as `jv.offset` does.
        let stepped = a.slice(1..a.len()).slice(below..a.len() - 1);
        assert!(!stepped.ptr_eq(&a.slice(JQ_SLICE_OFFSET_LIMIT..a.len())));
        assert_eq!(values(&stepped), values(&at));
        // The copy starts its own storage: a view of it is a view again.
        assert!(at.slice(1..3).ptr_eq(&at.slice(1..3)));
    }

    /// #8425: `slice_of_slice` answers as two `slice` calls do, but where the first range is one
    /// jq copies, the answer holds the second range's elements alone (or the copy up to its end,
    /// where it starts past 0 and ends past 65,536): the tail copy is not kept alive behind a
    /// two-element window (a loop of `.[$i:][:2]` held one tail per iteration).
    #[test]
    fn a_slice_of_a_copied_slice_holds_only_its_own_elements_8425() {
        let limit = JQ_SLICE_OFFSET_LIMIT;
        let len = limit + 1000;
        let a = ints(0..len as i64);
        let at = limit as i64;
        // The first range is a copy in jq: a fresh array of the second range alone.
        let two = a.slice_of_slice(limit..len, 0..2);
        assert_eq!(values(&two), [at, at + 1]);
        assert_eq!(
            two.inner.len(),
            2,
            "the copied tail is not kept behind the window"
        );
        assert!(!two.ptr_eq(&a.slice_of_slice(limit..len, 0..2)));
        let whole = a.slice_of_slice(limit..len, 0..1000);
        assert_eq!(whole.inner.len(), 1000);
        assert!(a.slice_of_slice(limit..len, 5..5).is_empty());
        // The first range is a view: a view at the composed offset, as two `slice` calls make.
        let below = limit - 1;
        let view = a.slice_of_slice(below..len, 0..2);
        assert!(view.ptr_eq(&a.slice(below..below + 2)));
        assert!(view.ptr_eq(&a.slice(below..len).slice(0..2)));
        assert!(a.slice_of_slice(0..len, 0..len).ptr_eq(&a));
        // The composed offset reaches the limit only through the second range: that one copies.
        let stepped = a.slice_of_slice(below..len, 1..3);
        assert_eq!(values(&stepped), [at, at + 1]);
        assert_eq!(stepped.inner.len(), 2);
        assert!(!stepped.ptr_eq(&a.slice(limit..limit + 2)));
    }

    /// #8425 review: where the second range of a copied first one ends past 65,536, the answer
    /// keeps jq's offset `inner.start` on the copy, so a later slice reaching 65,536 into the copy
    /// is a copy (a fresh node per evaluation), as in jq, not a view.
    #[test]
    fn a_slice_of_a_copied_slice_keeps_jqs_offset_past_the_limit_8425() {
        let limit = JQ_SLICE_OFFSET_LIMIT;
        let a = ints(0..(2 * limit + 10) as i64);
        let outer = limit..2 * limit + 10;
        let later = |a: &ArrayVec| {
            a.slice_of_slice(outer.clone(), 1..limit + 5)
                .slice(limit - 1..limit)
        };
        assert!(
            !later(&a).ptr_eq(&later(&a)),
            "offset 1 + 65,535 copies in jq"
        );
        assert_eq!(values(&later(&a)), [(2 * limit) as i64]);
        // Below the limit a later slice is a view in both, whatever the copy's offset.
        let x = a.slice_of_slice(outer.clone(), 1..limit);
        assert!(x
            .slice(limit - 2..limit - 1)
            .ptr_eq(&x.slice(limit - 2..limit - 1)));
        // From offset 0 the inner range alone is kept, and a later slice past the limit copies.
        let y = a.slice_of_slice(outer.clone(), 0..limit + 5);
        assert_eq!(y.inner.len(), limit + 5);
        assert!(!y.slice(limit..limit + 1).ptr_eq(&y.slice(limit..limit + 1)));
        // Past the limit the copy holds `inner.end` elements, not the whole first range.
        assert_eq!(
            a.slice_of_slice(outer.clone(), 1..limit + 5).inner.len(),
            limit + 5
        );
        // The edge of the exact copy: `inner.end` = 65,536 copies the inner range alone, at
        // offset 0, so 65,535 further on is a view; 65,537 keeps offset 1, and the same slice
        // reaches 65,536 and copies.
        let at_limit = a.slice_of_slice(outer.clone(), 1..limit);
        assert_eq!(at_limit.inner.len(), limit - 1);
        let just_past = a.slice_of_slice(outer.clone(), 1..limit + 1);
        assert!(
            !just_past
                .slice(limit - 1..limit)
                .ptr_eq(&just_past.slice(limit - 1..limit)),
            "offset 1 + 65,535 copies in jq: two slices of one copy are two arrays"
        );
        assert_eq!(
            values(&just_past.slice(limit - 1..limit)),
            [(2 * limit) as i64]
        );
        // A second range starting 65,536 into the copy copies again, at offset 0: its own
        // slices are views.
        let far = a.slice_of_slice(outer, limit..limit + 5);
        assert_eq!(values(&far.slice(0..1)), [(2 * limit) as i64]);
        assert!(far.slice(0..1).ptr_eq(&far.slice(0..1)));
        assert!(far.slice(1..2).ptr_eq(&far.slice(1..2)));
    }

    #[test]
    fn a_write_through_a_shared_window_copies_only_the_window() {
        let a = ints(0..1000);
        let mut s = a.slice(10..12);
        s[0] = OwnedValue::Int(-1);
        assert_eq!(values(&s), [-1, 11]);
        assert_eq!(
            values(&a[10..12]),
            [10, 11],
            "the shared storage is untouched"
        );
        assert!(!a.is_shared() && !s.is_shared());
        assert!(
            s.make_vec().capacity() < 1000,
            "the copy holds the window, not the storage"
        );
    }

    #[test]
    fn a_write_through_a_unique_window_stays_in_place() {
        let mut a = ints(0..5);
        a.cut(1..4);
        let storage = a.inner.as_ptr();
        a[0] = OwnedValue::Int(-1);
        assert_eq!(values(&a), [-1, 2, 3]);
        assert_eq!(a.inner.as_ptr(), storage);
        assert_eq!((a.start, a.len), (1, 3));
    }

    #[test]
    fn make_vec_compacts_the_window_and_writes_the_new_length_back() {
        let mut a = ints(0..6);
        a.cut(2..5);
        {
            let mut vec = a.make_vec();
            assert_eq!(values(&vec), [2, 3, 4]);
            vec.push(OwnedValue::Int(9));
            vec.remove(0);
        }
        assert_eq!(values(&a), [3, 4, 9]);
        assert_eq!((a.start, a.len), (0, 3));
        // A shared window is copied out, and the other handle keeps its own.
        let b = a.slice(1..3);
        let mut c = b.clone();
        c.make_vec().push(OwnedValue::Int(10));
        assert_eq!(values(&c), [4, 9, 10]);
        assert_eq!(values(&b), [4, 9]);
        // A guard leaked mid-write leaves an empty window, never a dangling one.
        let mut d = ints(0..3);
        core::mem::forget(d.make_vec());
        assert!(d.is_empty());
    }

    #[test]
    fn a_fold_of_unique_cuts_moves_its_offset_as_jq_does() {
        let len = JQ_SLICE_OFFSET_LIMIT as i64 + 4_464;
        let mut a = ints(0..len);
        let mut compactions = 0;
        // The storage is never copied out (a forced copy is recorded); a
        // compaction moves elements within it, and may give back the
        // allocation's tail (#7260: the block itself can move then).
        let ((), copies) = crate::jq::share_stats::measure(|| {
            while a.len() > 10 {
                a.cut(1..a.len());
                // Never more than jq's 16-bit offset of cut-off elements kept alive, and the tail
                // past the window is dropped at once.
                assert!((a.start as usize) < JQ_SLICE_OFFSET_LIMIT);
                assert_eq!(a.inner.len(), a.start as usize + a.len());
                if a.start == 0 {
                    compactions += 1;
                }
            }
        });
        assert!(
            copies.is_empty(),
            "compacted in place, not copied: {copies:?}"
        );
        assert_eq!(values(&a), (len - 10..len).collect::<Vec<_>>());
        // One compaction, where jq's offset reached 65,536 and `jvp_array_slice` copied; after
        // it the offset counts from 0 again, as the copy's does.
        assert_eq!(compactions, 1);
        assert_eq!(a.start as usize, len as usize - 10 - JQ_SLICE_OFFSET_LIMIT);
        // Cutting to nothing gives a fresh `[]`.
        a.cut(3..3);
        assert!(a.is_empty() && a.inner.is_empty());
    }

    #[test]
    fn an_append_to_a_unique_window_keeps_its_offset() {
        let mut a = ints(0..6);
        a.cut(2..3);
        // Within the block's capacity, so the block does not move either.
        let storage = a.inner.as_ptr();
        a.push(OwnedValue::Int(9));
        a.extend([OwnedValue::Int(10), OwnedValue::Int(11)]);
        assert_eq!(values(&a), [2, 9, 10, 11]);
        assert_eq!(
            (a.start, a.len),
            (2, 4),
            "`jvp_array_write` appends to the view in place"
        );
        assert_eq!(a.inner.as_ptr(), storage);
        // A queue (peel the front, push the back) never compacts before jq's offset limit,
        // and never copies the storage out (growing it may move the block).
        let ((), copies) = crate::jq::share_stats::measure(|| {
            for i in 0..1_000 {
                a.cut(1..a.len());
                a.push(OwnedValue::Int(100 + i));
            }
        });
        assert!(copies.is_empty(), "{copies:?}");
        assert_eq!(a.len(), 4);
        assert_eq!(a.start, 1_002);
        // An append to a shared window copies the window out and leaves the other handle alone.
        let b = a.clone();
        a.push(OwnedValue::Int(-1));
        assert_eq!(a.len(), 5);
        assert_eq!(b.len(), 4);
        assert!(!a.ptr_eq(&b));
    }

    #[test]
    #[should_panic(expected = "out of bounds")]
    fn a_slice_past_the_window_panics_in_every_build() {
        let _ = ints(0..3).slice(1..4);
    }

    #[test]
    #[should_panic(expected = "out of bounds")]
    fn a_cut_past_the_window_panics_in_every_build() {
        ints(0..3).cut(2..4);
    }

    #[test]
    fn every_way_out_of_a_window_yields_exactly_its_elements() {
        let shared = ints(0..8);
        let window = shared.slice(2..6);
        assert_eq!(values(&window.clone().into_vec()), [2, 3, 4, 5]);
        assert_eq!(
            values(&window.clone().into_iter().collect::<Vec<_>>()),
            [2, 3, 4, 5]
        );
        assert_eq!(
            values(&window.clone().into_iter().rev().collect::<Vec<_>>()),
            [5, 4, 3, 2]
        );
        assert_eq!(window.clone().into_iter().len(), 4);
        assert_eq!(
            values(&(&window).into_iter().cloned().collect::<Vec<_>>()),
            [2, 3, 4, 5]
        );
        drop(shared);
        // Now unique: by move, still exactly the window.
        let mut unique = window;
        unique.cut(1..4);
        assert_eq!(values(&unique.clone().into_vec()), [3, 4, 5]);
        assert_eq!(values(&unique.into_iter().collect::<Vec<_>>()), [3, 4, 5]);
        // Equality, `Debug` and `Vec` comparison read the window only.
        let a = ints(0..4);
        assert_eq!(
            a.slice(1..3),
            ArrayVec::from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
        );
        assert_eq!(a.slice(1..3), vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
        assert_eq!(alloc::format!("{:?}", a.slice(3..4)), "[Int(3)]");
    }

    #[test]
    fn a_cut_of_a_shared_window_is_its_slice() {
        let a = ints(0..5);
        let mut b = a.clone();
        b.cut(1..3);
        assert_eq!(values(&b), [1, 2]);
        assert!(
            b.ptr_eq(&a.slice(1..3)),
            "a view on the shared storage, as `slice` makes it"
        );
        assert_eq!(
            values(&a),
            [0, 1, 2, 3, 4],
            "the other handle keeps its window"
        );
    }

    #[test]
    fn the_vec_guard_prints_as_its_elements() {
        let mut a = ints(1..3);
        assert_eq!(alloc::format!("{:?}", a.make_vec()), "[Int(1), Int(2)]");
    }

    /// An element that counts its drops, so a window's teardown is seen to release every element
    /// of its storage, in or out of the window, exactly once.
    #[derive(Clone)]
    struct Counted(Rc<Cell<usize>>);

    impl Drop for Counted {
        fn drop(&mut self) {
            self.0.set(self.0.get() + 1);
        }
    }

    impl Teardown for Counted {}

    #[test]
    fn dropping_a_window_releases_every_element_of_its_storage_once() {
        let dropped = Rc::new(Cell::new(0));
        let make = || -> ArrayOf<Counted> { (0..10).map(|_| Counted(dropped.clone())).collect() };

        let mut unique = make();
        unique.cut(3..7);
        assert_eq!(
            dropped.get(),
            3,
            "a unique cut drops the tail it cuts off at once"
        );
        drop(unique);
        assert_eq!(dropped.get(), 10);

        dropped.set(0);
        let storage = make();
        let view = storage.slice(2..4);
        drop(storage);
        assert_eq!(dropped.get(), 0, "the view keeps the storage alive");
        let kept: Vec<Counted> = view.into_iter().collect();
        assert_eq!(
            dropped.get(),
            8,
            "consuming the last handle releases the rest"
        );
        drop(kept);
        assert_eq!(dropped.get(), 10);
    }

    /// An element whose destructor panics: a window being cut, compacted or lent out must not be
    /// left pointing past its `Vec` when that panic is caught.
    #[derive(Clone)]
    struct Bomb(bool);

    impl Drop for Bomb {
        fn drop(&mut self) {
            if self.0 && !std::thread::panicking() {
                panic!("bomb");
            }
        }
    }

    impl Teardown for Bomb {}

    #[test]
    fn a_destructor_that_panics_mid_cut_leaves_a_readable_window() {
        let build = || -> ArrayOf<Bomb> { (0..10).map(|i| Bomb(i == 8)).collect() };
        let mut cut = build();
        let caught = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| cut.cut(1..4)));
        assert!(caught.is_err());
        assert!(
            cut.len() <= cut.inner.len(),
            "the window stays inside its storage"
        );
        let _ = cut.iter().count();

        let mut lent = build();
        lent.cut(0..9);
        let caught = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| {
            lent.make_vec().truncate(2);
        }));
        assert!(caught.is_err());
        assert!(lent.start as usize + lent.len() <= lent.inner.len());
        // Defuse what is left before it drops. `cut`'s bomb went off in its own `truncate`, and
        // what is left of its storage (elements 0..4) holds none.
        for bomb in lent.make_vec().iter_mut() {
            bomb.0 = false;
        }
    }

    /// A whole-window `cut` keeps the source handle, but it still drops whatever lies past the
    /// window in its storage. If one of those destructors panics, the window is left empty, so
    /// the handle must not be left attached to it (#7243 follow-up): an empty array would
    /// otherwise claim to be the unmodified source node.
    #[test]
    fn a_destructor_that_panics_mid_whole_window_cut_leaves_no_source() {
        let src = Rc::new(NodeSource::origin(4, 2));
        let storage: ArrayOf<Bomb> = (0..10).map(|i| Bomb(i == 8)).collect();
        let mut view = storage.slice(2..4);
        drop(storage);
        // `view` now owns its storage alone, with elements 4..10 (the bomb among them) past its
        // window.
        view.set_source(Rc::clone(&src));
        let caught = std::panic::catch_unwind(core::panic::AssertUnwindSafe(|| view.cut(0..2)));
        assert!(caught.is_err(), "the bomb past the window went off");
        assert!(view.start as usize + view.len() <= view.inner.len());
        assert!(
            view.source().is_none(),
            "an emptied window must not keep the source of the node it no longer holds"
        );
        assert_eq!(
            Rc::strong_count(&src),
            1,
            "the detached handle was released"
        );
        drop(view);

        // Without a panic the same cut keeps the handle.
        let storage: ArrayOf<Bomb> = (0..10).map(|_| Bomb(false)).collect();
        let mut view = storage.slice(2..4);
        drop(storage);
        view.set_source(Rc::clone(&src));
        view.cut(0..2);
        assert_eq!(view.len(), 2);
        assert_eq!(view.source(), Some(&*src));
    }

    /// The whole window wins over the empty-range rule: `slice(0..0)`/`cut(0..0)` of an empty
    /// sourced array is still a fresh `[]` (jq's `jv_array()`), but it keeps the handle, while an
    /// empty slice or cut of a non-empty array drops it.
    #[test]
    fn an_empty_whole_window_keeps_the_source() {
        let src = Rc::new(NodeSource::origin(1, 1));
        let empty = ArrayVec::new().with_source(Rc::clone(&src));
        let sliced = empty.slice(0..0);
        assert!(sliced.is_empty());
        assert_eq!(sliced.source(), Some(&*src));
        assert!(
            !sliced.ptr_eq(&empty),
            "still a fresh `[]`, as `jv_array()` is"
        );

        let mut shared_cut = empty.clone();
        shared_cut.cut(0..0);
        assert_eq!(shared_cut.source(), Some(&*src), "shared handle");
        let mut unique_cut = ArrayVec::new().with_source(Rc::clone(&src));
        unique_cut.cut(0..0);
        assert_eq!(unique_cut.source(), Some(&*src), "unique handle");

        let full = ArrayVec::from(vec![OwnedValue::Int(1)]).with_source(Rc::clone(&src));
        assert!(full.slice(1..1).source().is_none());
        let mut cut = full.clone();
        cut.cut(0..0);
        assert!(cut.source().is_none());
        drop((empty, sliced, shared_cut, unique_cut, cut, full));
        assert_eq!(Rc::strong_count(&src), 1);
    }

    /// The window is the width of `OwnedValue::String`'s payload, so `OwnedValue` stays 32 (pinned
    /// in `owned_value_is_32_bytes_because_its_containers_are_one_pointer_3000`).
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn the_window_is_three_words() {
        assert_eq!(
            core::mem::size_of::<ArrayVec>(),
            3 * core::mem::size_of::<usize>()
        );
        assert_eq!(core::mem::size_of::<OwnedValue>(), 32);
    }

    /// `OwnedValue`'s identity reads the window: `shares_storage_with` and `jq_identical`.
    #[test]
    fn owned_value_identity_reads_the_window() {
        let items = ints(0..4);
        let a = OwnedValue::Array(items.clone());
        let one = OwnedValue::Array(items.slice(1..3));
        let two = OwnedValue::Array(items.slice(1..3));
        let other = OwnedValue::Array(items.slice(1..4));
        assert!(one.shares_storage_with(&two));
        assert!(!one.shares_storage_with(&other));
        assert!(!one.shares_storage_with(&a));
    }
}

#[cfg(test)]
mod spelled_scalar_tests_2802 {
    use super::*;

    fn spelled(kind: ScalarKind, text: &str) -> OwnedValue {
        OwnedValue::SpelledScalar(kind, text.into())
    }

    /// Every spelling ADR-0028 names, with what it resolves to.
    fn spellings() -> Vec<(OwnedValue, OwnedValue)> {
        let mut out = Vec::new();
        for text in ["~", "Null", "NULL", ""] {
            out.push((spelled(ScalarKind::Null, text), OwnedValue::Null));
        }
        for text in ["True", "TRUE"] {
            out.push((spelled(ScalarKind::True, text), OwnedValue::Bool(true)));
        }
        for text in ["False", "FALSE"] {
            out.push((spelled(ScalarKind::False, text), OwnedValue::Bool(false)));
        }
        out
    }

    #[test]
    fn canonical_resolves_every_spelling_and_borrows_everything_else() {
        for (value, resolved) in spellings() {
            assert_eq!(*value.canonical(), resolved, "{value:?}");
            assert!(matches!(value.canonical(), Cow::Owned(_)));
        }
        for plain in [OwnedValue::Null, OwnedValue::Bool(true), OwnedValue::Int(3)] {
            assert!(matches!(plain.canonical(), Cow::Borrowed(_)));
        }
    }

    #[test]
    fn type_readers_see_the_resolved_value() {
        for (value, resolved) in spellings() {
            assert_eq!(value.type_name(), resolved.type_name());
            assert_eq!(value.is_null(), resolved.is_null());
            assert_eq!(value.is_truthy(), resolved.is_truthy());
            assert_eq!(value.as_bool(), resolved.as_bool());
            assert_eq!(value.to_json(), resolved.to_json());
        }
    }

    /// Equality and ordering see a spelled scalar as what it resolved to, in both modes and
    /// nested; only the owner-approved text comparison of P2/P3 will differ (ADR-0028).
    #[test]
    fn equality_and_ordering_read_a_spelling_as_its_value() {
        use crate::jq::eval::compare_values;
        use crate::jq::{JqSemantics, YqSemantics};
        for (value, resolved) in spellings() {
            assert_eq!(value, resolved);
            assert_eq!(resolved, value);
            assert!(owned_value_eq::<JqSemantics>(&value, &resolved));
            assert!(owned_value_eq::<YqSemantics>(&value, &resolved));
            assert_ne!(value, OwnedValue::Int(0));
            let nested = OwnedValue::array_from(vec![value.clone()]);
            assert_eq!(nested, OwnedValue::array_from(vec![resolved.clone()]));
            for other in [
                OwnedValue::Null,
                OwnedValue::Bool(false),
                OwnedValue::Bool(true),
                OwnedValue::Int(1),
            ] {
                assert_eq!(
                    compare_values::<JqSemantics>(&value, &other),
                    compare_values::<JqSemantics>(&resolved, &other)
                );
                assert_eq!(
                    compare_values::<YqSemantics>(&other, &value),
                    compare_values::<YqSemantics>(&other, &resolved)
                );
            }
        }
    }
}

/// Carrier 2a container layout and [`NodeSource`] lifecycle tests (ADR-0030, #7243).
#[cfg(test)]
mod carrier_2a_tests_7243 {
    use super::*;
    use alloc::rc::Rc;
    use alloc::vec;

    #[test]
    #[cfg(target_pointer_width = "64")]
    fn container_and_value_sizes_are_pinned_for_carrier_2a() {
        assert_eq!(core::mem::size_of::<ArrayOf<OwnedValue>>(), 24);
        assert_eq!(core::mem::size_of::<ObjectMapOf<OwnedValue>>(), 16);
        assert_eq!(core::mem::size_of::<OwnedValue>(), 32);
        assert_eq!(core::mem::size_of::<Option<SrcRef>>(), 8);
        assert_eq!(core::mem::size_of::<Option<Rc<NodeSource>>>(), 8);
    }

    #[test]
    fn array_source_clone_equality_identity_and_debug() {
        let node = SrcRef::at(0, 6).expect("6 fits a handle");
        assert_eq!(node.bp_position(), 6);
        let src_a = Rc::new(NodeSource::origin(1, 0).with_node(node));
        let src_b = Rc::new(NodeSource::origin(3, 2));

        let plain = ArrayVec::from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
        assert!(plain.source().is_none());

        let sourced = plain.clone().with_source(Rc::clone(&src_a));
        assert_eq!(sourced.source(), Some(&*src_a));
        assert_eq!(sourced.source().unwrap().doc_index, 1);
        assert_eq!(sourced.source().unwrap().file_index, 0);
        assert_eq!(sourced.source().unwrap().node, Some(node));

        // Equality, storage identity (`ptr_eq` / `storage_key`), and `Debug` ignore `src`.
        assert_eq!(sourced, plain);
        assert!(sourced.ptr_eq(&plain));
        assert_eq!(sourced.storage_key(), plain.storage_key());
        assert_eq!(alloc::format!("{sourced:?}"), alloc::format!("{plain:?}"));

        // Cloning shares the `Rc<NodeSource>`, and replacing/clearing on one handle leaves the other untouched.
        let mut copy = sourced.clone();
        assert!(Rc::ptr_eq(
            sourced.source_rc().unwrap(),
            copy.source_rc().unwrap()
        ));
        copy.set_source(Rc::clone(&src_b));
        assert_eq!(sourced.source(), Some(&*src_a));
        assert_eq!(copy.source(), Some(&*src_b));
        copy.clear_source();
        assert!(copy.source().is_none());
        assert_eq!(sourced.source(), Some(&*src_a));

        drop(copy);
        drop(sourced);
        assert_eq!(Rc::strong_count(&src_a), 1);
        assert_eq!(Rc::strong_count(&src_b), 1);
    }

    #[test]
    fn array_slice_cut_and_cow_mutations_propagate_or_invalidate_source() {
        let src = Rc::new(NodeSource::origin(2, 1));
        let build = || {
            ArrayVec::from(vec![
                OwnedValue::Int(10),
                OwnedValue::Int(20),
                OwnedValue::Int(30),
                OwnedValue::Int(40),
            ])
            .with_source(Rc::clone(&src))
        };

        // Whole-window slice keeps `src`; proper sub-slice and empty slice drop it.
        let a = build();
        assert_eq!(a.slice(0..4).source(), Some(&*src));
        assert!(a.slice(1..3).source().is_none());
        assert!(a.slice(2..2).source().is_none());
        drop(a);

        // Whole-window cut keeps `src`; proper sub-cut and empty cut drop it.
        let mut a = build();
        a.cut(0..4);
        assert_eq!(a.source(), Some(&*src));
        a.cut(1..3);
        assert!(a.source().is_none());
        let mut a = build();
        a.cut(2..2);
        assert!(a.source().is_none());

        // `DerefMut` clears `src` on both unique and shared handles; cloned handle keeps its `src`.
        let mut unique = build();
        unique[0] = OwnedValue::Int(99);
        assert!(unique.source().is_none());

        let orig = build();
        let mut shared = orig.clone();
        shared[0] = OwnedValue::Int(99);
        assert!(shared.source().is_none());
        assert_eq!(orig.source(), Some(&*src));

        // `make_vec`, `push`, and `extend` clear `src` on unique and shared handles.
        let mut a = build();
        a.make_vec().push(OwnedValue::Int(50));
        assert!(a.source().is_none());

        let mut a = build();
        a.push(OwnedValue::Int(50));
        assert!(a.source().is_none());

        let mut a = build();
        a.extend([OwnedValue::Int(50)]);
        assert!(a.source().is_none());

        let mut a = orig.clone();
        a.push(OwnedValue::Int(50));
        assert!(a.source().is_none());
        assert_eq!(orig.source(), Some(&*src));

        // By-value conversions release `Rc<NodeSource>` cleanly with zero leaks.
        drop(orig);
        drop(shared);
        drop(build().into_vec());
        drop(build().into_iter().collect::<Vec<_>>());
        let keep = build();
        drop(keep.clone().into_vec());
        drop(keep.clone().into_iter().collect::<Vec<_>>());
        drop(keep);
        assert_eq!(
            Rc::strong_count(&src),
            1,
            "all ArrayOf drops and conversions must release Rc<NodeSource>"
        );
    }

    /// ADR-0030 P2 decision 4 (#5429): a proper slice, a slice of a slice and a cut of an array
    /// with per-element handles share the table from a later start; the start accumulates across
    /// the copy past `JQ_SLICE_OFFSET_LIMIT`.
    #[test]
    fn slices_and_cuts_share_the_element_table_from_a_later_start_5429() {
        let refs = |at: &[usize]| -> Vec<Option<usize>> { at.iter().map(|&i| Some(i)).collect() };
        let handles = |arr: &ArrayVec| -> Option<Vec<Option<usize>>> {
            arr.source()
                .and_then(|src| src.elem_refs(arr.len()))
                .map(|elems| {
                    elems
                        .iter()
                        .map(|elem| elem.map(SrcRef::bp_position))
                        .collect()
                })
        };
        let table: Rc<[Option<SrcRef>]> = (0..6).map(|i| SrcRef::at(0, 10 + i)).collect();
        let build = || {
            ArrayVec::from((0..6).map(OwnedValue::Int).collect::<Vec<_>>()).with_source(Rc::new(
                NodeSource::origin(0, 0).with_elems(Rc::clone(&table)),
            ))
        };
        let a = build();
        assert_eq!(handles(&a), Some(refs(&[10, 11, 12, 13, 14, 15])));
        let tail = a.slice(1..6);
        assert_eq!(handles(&tail), Some(refs(&[11, 12, 13, 14, 15])));
        // A slice of the slice adds to its start, and shares the one table.
        let inner = tail.slice(2..4);
        assert_eq!(handles(&inner), Some(refs(&[13, 14])));
        assert!(Rc::ptr_eq(
            inner.source().unwrap().elems.as_ref().unwrap(),
            &table
        ));
        assert_eq!(
            handles(&a.slice_of_slice(1..6, 1..3)),
            Some(refs(&[12, 13]))
        );
        // An empty slice has no element to name.
        assert!(a.slice(3..3).source().is_none());
        // A cut, unique and shared.
        let mut cut = build();
        cut.cut(2..5);
        assert_eq!(handles(&cut), Some(refs(&[12, 13, 14])));
        cut.cut(1..2);
        assert_eq!(handles(&cut), Some(refs(&[13])));
        let keep = build();
        let mut shared = keep.clone();
        shared.cut(4..6);
        assert_eq!(handles(&shared), Some(refs(&[14, 15])));
        // A write clears the slice's handles as it clears any array's.
        let mut written = a.slice(1..3);
        written[0] = OwnedValue::Int(99);
        assert!(written.source().is_none());
        // A source made for another window reads no handle.
        let other =
            ArrayVec::from(vec![OwnedValue::Null]).with_source(Rc::clone(a.source_rc().unwrap()));
        assert_eq!(handles(&other), None);
        // An array with no source pays nothing and gets none.
        let plain = ArrayVec::from((0..6).map(OwnedValue::Int).collect::<Vec<_>>());
        assert!(plain.slice(1..3).source().is_none());
    }

    /// The copy a slice makes at `JQ_SLICE_OFFSET_LIMIT` keeps the handles, offset by the whole
    /// distance into the original table (#5429).
    #[test]
    fn slice_copied_past_the_offset_limit_keeps_its_handles_5429() {
        let n = JQ_SLICE_OFFSET_LIMIT + 4;
        let table: Rc<[Option<SrcRef>]> = (0..n).map(|i| SrcRef::at(0, i)).collect();
        let a = ArrayVec::from(vec![OwnedValue::Null; n])
            .with_source(Rc::new(NodeSource::origin(0, 0).with_elems(table)));
        let far = a.slice(JQ_SLICE_OFFSET_LIMIT + 1..n);
        let elems = far
            .source()
            .and_then(|src| src.elem_refs(far.len()))
            .unwrap();
        assert_eq!(
            elems[0].map(SrcRef::bp_position),
            Some(JQ_SLICE_OFFSET_LIMIT + 1)
        );
        let deeper = far.slice(1..3);
        let elems = deeper
            .source()
            .and_then(|src| src.elem_refs(deeper.len()))
            .unwrap();
        assert_eq!(
            elems
                .iter()
                .map(|e| e.map(SrcRef::bp_position))
                .collect::<Vec<_>>(),
            vec![
                Some(JQ_SLICE_OFFSET_LIMIT + 2),
                Some(JQ_SLICE_OFFSET_LIMIT + 3)
            ]
        );
        let viewed = a.slice_of_slice(JQ_SLICE_OFFSET_LIMIT..n, 2..4);
        let elems = viewed
            .source()
            .and_then(|src| src.elem_refs(viewed.len()))
            .unwrap();
        assert_eq!(
            elems[0].map(SrcRef::bp_position),
            Some(JQ_SLICE_OFFSET_LIMIT + 2)
        );
    }

    #[test]
    fn owned_value_source_accessors_work_on_containers_and_ignore_scalars() {
        let src = Rc::new(NodeSource::origin(7, 3));

        let mut arr = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
        assert!(arr.set_source(Rc::clone(&src)));
        assert_eq!(arr.source(), Some(&*src));
        assert!(Rc::ptr_eq(arr.source_rc().unwrap(), &src));
        arr.clear_source();
        assert!(arr.source().is_none());

        let obj = OwnedValue::object_from(IndexMap::from([("k".into(), OwnedValue::Int(1))]))
            .with_source(Rc::clone(&src));
        assert_eq!(obj.source(), Some(&*src));
        assert_eq!(
            obj,
            OwnedValue::object_from(IndexMap::from([("k".into(), OwnedValue::Int(1))]))
        );
        drop(obj);

        let scalars = [
            OwnedValue::Null,
            OwnedValue::Bool(true),
            OwnedValue::Int(42),
            OwnedValue::Float(1.5),
            OwnedValue::string("hi"),
            OwnedValue::NumberLiteral(NumberRepr::Int(1), "1".into()),
            OwnedValue::SpelledScalar(ScalarKind::Null, "~".into()),
        ];
        for mut scalar in scalars {
            assert!(scalar.source().is_none());
            assert!(!scalar.set_source(Rc::clone(&src)));
            assert!(scalar.source().is_none());
            let mut scalar = scalar.with_source(Rc::clone(&src));
            assert!(scalar.source().is_none());
            scalar.clear_source();
            assert!(scalar.source().is_none());
        }
        assert_eq!(Rc::strong_count(&src), 1);
    }

    #[test]
    fn deep_sourced_containers_tear_down_without_leaking_source_rc() {
        let src = Rc::new(NodeSource::origin(0, 0));

        let mut deep_arr = OwnedValue::Null;
        for _ in 0..1_000 {
            deep_arr = OwnedValue::array_from(vec![deep_arr]).with_source(Rc::clone(&src));
        }
        drop(deep_arr);
        assert_eq!(Rc::strong_count(&src), 1);

        let mut deep_obj = OwnedValue::Null;
        for _ in 0..1_000 {
            let mut map = ObjectMap::new();
            map.insert("a".into(), deep_obj);
            map.push_occurrence("a".into(), OwnedValue::Int(1));
            map.set_source(Rc::clone(&src));
            deep_obj = OwnedValue::Object(map);
        }
        drop(deep_obj);
        assert_eq!(Rc::strong_count(&src), 1);

        let mut deep_obj_src_only = OwnedValue::Null;
        for _ in 0..1_000 {
            let mut map = ObjectMap::new();
            map.insert("a".into(), deep_obj_src_only);
            map.set_source(Rc::clone(&src));
            deep_obj_src_only = OwnedValue::Object(map);
        }
        drop(deep_obj_src_only);
        assert_eq!(Rc::strong_count(&src), 1);

        // Branching combs past `drop_depth::LIMIT` (256) so iterative teardown
        // exercises `TeardownStep::Descend` and `teardown_pop_parent` clearing
        // `self.extra = None` as well as `TeardownStep::Tail`.
        let mut branching_obj = OwnedValue::Null;
        for _ in 0..350 {
            let mut map = ObjectMap::new();
            map.insert(
                "a".into(),
                OwnedValue::array_from(vec![OwnedValue::Int(1)]).with_source(Rc::clone(&src)),
            );
            map.push_occurrence("a".into(), branching_obj);
            map.push_occurrence(
                "a".into(),
                OwnedValue::array_from(vec![OwnedValue::Int(2)]).with_source(Rc::clone(&src)),
            );
            map.set_source(Rc::clone(&src));
            branching_obj = OwnedValue::Object(map);
        }
        drop(branching_obj);
        assert_eq!(Rc::strong_count(&src), 1);

        let mut branching_arr = OwnedValue::Null;
        for _ in 0..350 {
            let leaf =
                OwnedValue::array_from(vec![OwnedValue::Int(1)]).with_source(Rc::clone(&src));
            branching_arr =
                OwnedValue::array_from(vec![leaf, branching_arr]).with_source(Rc::clone(&src));
        }
        drop(branching_arr);
        assert_eq!(Rc::strong_count(&src), 1);
    }
}
