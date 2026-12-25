//! Lazy JSON values for jq evaluation.
//!
//! `JqValue` is the core value type for jq evaluation. It can represent either:
//! - A lazy reference to a value in the original JSON bytes (via `JsonCursor`)
//! - A materialized value that was computed during evaluation
//!
//! This design enables:
//! - Zero-copy navigation for pass-through queries (`.foo`, `.[]`, etc.)
//! - Preserved number formatting (e.g., `4e4` stays as `4e4` in output)
//! - Minimal memory usage - only materialize when computation requires it
//! - Mixed lazy/materialized arrays and objects

#[cfg(not(test))]
use alloc::borrow::{Cow, ToOwned};
#[cfg(not(test))]
use alloc::boxed::Box;
#[cfg(not(test))]
use alloc::string::{String, ToString};
#[cfg(not(test))]
use alloc::vec::Vec;

// Only the test module builds a map literal directly now; the enum's own
// object arm goes through `ObjectMapOf` (#3000).
#[cfg(test)]
use indexmap::IndexMap;
#[cfg(test)]
use std::borrow::Cow;

use crate::json::light::{JsonCursor, StandardJson};
// `JqValue` is the representation `succinctly jq` prints through -- the yq
// runner never constructs one -- so every number literal it materializes is
// read under jq's number model (#2936). Stated once here rather than at each
// of the sites below.
use super::eval::JqSemantics;

use super::document::{
    effective_len, effective_len_checked, key_display_string, DistinctKeyCursors, DocumentFields,
};
use super::error::EvalError;
use super::escape::write_json_body_jq;
use super::expr::Literal;
use super::value::{
    assert_value_tree_depth, infinite_float_preview_text, NumberRepr, ObjectMapOf, OwnedValue,
};

/// A JSON value for jq evaluation - lazy by default, materialized when needed.
///
/// For pass-through operations (field access, iteration, slicing), values stay
/// as `Cursor` references to the original JSON bytes. This preserves the exact
/// text representation (including number formatting like `4e4`) and avoids
/// allocation.
///
/// When computation is required (arithmetic, string operations, object/array
/// construction with computed values), values are materialized into the
/// appropriate owned variant.
#[derive(Debug, Clone)]
pub enum JqValue<'a, W = Vec<u64>> {
    /// Lazy reference to a value in the original JSON bytes.
    ///
    /// The cursor provides navigation methods and access to the raw bytes.
    /// Use `text_range()` to get the byte range for direct output.
    Cursor(JsonCursor<'a, W>),

    /// JSON null (materialized).
    Null,

    /// JSON boolean (materialized).
    Bool(bool),

    /// JSON integer (materialized, stored as i64 for precision).
    Int(i64),

    /// JSON floating-point number (materialized).
    Float(f64),

    /// Raw number bytes from original JSON (preserves formatting like `4e4`).
    ///
    /// This variant is used when a number is extracted from the original JSON
    /// but hasn't been parsed yet. When output, the original bytes are written
    /// directly, preserving formatting like `4e4` instead of `40000`.
    RawNumber(&'a [u8]),

    /// An owned, materialized counterpart to `RawNumber`: a number that has
    /// been through `OwnedValue` (array/object construction, `as` binding,
    /// `sort`, ...) but reached here untouched by arithmetic, so it still
    /// carries its document source text. See `OwnedValue::NumberLiteral`.
    NumberLiteral(Box<str>),

    /// JSON string (materialized).
    String(String),

    /// JSON array with potentially mixed lazy/materialized children.
    ///
    /// Created when constructing arrays with `[.a, .b + 1]` or collecting
    /// iteration results. Children can be `Cursor` (lazy) or materialized.
    Array(Vec<Self>),

    /// JSON object with potentially mixed lazy/materialized values.
    ///
    /// Created when constructing objects with `{a: .x, b: .y + 1}`.
    /// Keys are always strings, values can be lazy or materialized.
    ///
    /// Boxed through the same [`ObjectMapOf`] wrapper `OwnedValue::Object`
    /// uses (#3000), and for a reason specific to *this* enum:
    /// `try_from_owned` converts an `OwnedValue` tree into a `JqValue` tree
    /// object by object, freeing one map and allocating the other. If the
    /// two enums are different widths those chunk sizes differ, nothing
    /// freed fits what is asked for next, and peak RSS grows by the whole
    /// hole -- see [`ObjectMapOf`]'s own doc comment for the measurement.
    Object(ObjectMapOf<Self>),

    /// Lazy array of `keys_unsorted` results, backed by an object field
    /// iterator — not yet decoded into `String`s (#140). `write_json` and
    /// `print_json` stream each key's raw bytes straight from its cursor,
    /// so a bare `keys_unsorted` output never materializes a `Vec<String>`.
    ///
    /// `collapse` is the evaluation mode's duplicate-key rule, carried here
    /// rather than settled before construction (#1514). #1385 built this
    /// variant only for objects a `collapsed_fields` probe had already
    /// declared clean, which meant a whole extra cons-list walk -- with a
    /// `key_str()` decode per field -- ahead of the walk that writes the
    /// output. Every consumer below now applies the rule through
    /// `DistinctKeyCursors` during the walk it was making anyway.
    LazyKeysArray {
        /// The object whose keys this array presents.
        fields: crate::json::light::JsonFields<'a, W>,
        /// Whether a repeated key collapses onto its first occurrence.
        collapse: bool,
    },

    /// Lazy array-index range: `keys`/`keys_unsorted` on an array (#684).
    /// `[0, 1, ..., len-1]` is fully determined by `len` alone, so
    /// `write_json`/`print_json` write the digits directly — no
    /// `Vec<OwnedValue::Int>`/`Vec<Self>` ever built.
    LazyIndexRange(usize),
}

impl<'a, W: Clone + AsRef<[u64]>> JqValue<'a, W> {
    // =========================================================================
    // Constructors
    // =========================================================================

    /// Create a null value.
    #[inline]
    pub fn null() -> Self {
        JqValue::Null
    }

    /// Create a boolean value.
    #[inline]
    pub fn bool(b: bool) -> Self {
        JqValue::Bool(b)
    }

    /// Create an integer value.
    #[inline]
    pub fn int(n: i64) -> Self {
        JqValue::Int(n)
    }

    /// Create a float value.
    #[inline]
    pub fn float(f: f64) -> Self {
        JqValue::Float(f)
    }

    /// Create a string value.
    #[inline]
    pub fn string(s: impl Into<String>) -> Self {
        JqValue::String(s.into())
    }

    /// Create an empty array.
    #[inline]
    pub fn empty_array() -> Self {
        JqValue::Array(Vec::new())
    }

    /// Create an array from values.
    #[inline]
    pub fn array(values: Vec<Self>) -> Self {
        JqValue::Array(values)
    }

    /// Create an empty object.
    #[inline]
    pub fn empty_object() -> Self {
        JqValue::Object(ObjectMapOf::new())
    }

    /// Create an object from key-value pairs.
    #[inline]
    pub fn object(pairs: impl IntoIterator<Item = (String, Self)>) -> Self {
        JqValue::Object(pairs.into_iter().collect())
    }

    /// Create from a cursor (lazy reference).
    #[inline]
    pub fn from_cursor(cursor: JsonCursor<'a, W>) -> Self {
        JqValue::Cursor(cursor)
    }

    /// Create from a literal.
    ///
    /// Only `NumberLiteral` needs its own arm (#1062): `JqValue` defers
    /// parsing a number literal's text until it's actually read, unlike
    /// `OwnedValue::from_number_literal_boxed` (via `super::value::OwnedValue:
    /// From<Literal>`), which parses eagerly -- the two target types
    /// genuinely disagree on when that work happens, so this one arm can't
    /// delegate. Every other variant carries no such difference, so those
    /// route through the same canonical conversion `literal_to_owned` uses,
    /// rather than re-listing five arms a third time.
    pub fn from_literal(lit: &Literal) -> Self {
        match lit {
            // `repr` (#1062) is ignored here -- `JqValue`'s own laziness
            // (this arm's whole reason for existing, see the doc comment
            // above) means the parsed value is deliberately not read until
            // needed, regardless of whether a `NumberRepr` happens to
            // already be sitting on the node.
            // A parsed NaN (#3309) has no spelling to defer: its text is
            // jq's printing of it, so it takes the eager conversion, which
            // `from_owned` turns into the NaN itself.
            Literal::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => {
                JqValue::from_owned(OwnedValue::from(lit))
            }
            Literal::NumberLiteral(_repr, text) => JqValue::NumberLiteral(text.as_str().into()),
            _ => JqValue::from_owned(OwnedValue::from(lit)),
        }
    }

    /// Create from an OwnedValue.
    pub fn from_owned(owned: OwnedValue) -> Self {
        Self::from_owned_at_depth(owned, 0)
    }

    /// Panics past [`MAX_VALUE_TREE_DEPTH`](super::value::MAX_VALUE_TREE_DEPTH)
    /// levels of nesting (#1025) -- `OwnedValue::Array`/`Object` are `pub`
    /// and re-exported from `succinctly::jq`, so any library consumer can
    /// build a deeply-nested value with a plain loop (no recursion needed
    /// to construct it) and hand it to this constructor.
    fn from_owned_at_depth(owned: OwnedValue, depth: usize) -> Self {
        assert_value_tree_depth(depth);
        match owned {
            OwnedValue::Null => JqValue::Null,
            OwnedValue::Bool(b) => JqValue::Bool(b),
            OwnedValue::SpelledScalar(kind, _) => {
                Self::from_owned_at_depth(kind.canonical(), depth)
            }
            OwnedValue::Int(n) => JqValue::Int(n),
            OwnedValue::Float(f) => JqValue::Float(f),
            // A parsed NaN (#3309) has no number spelling to defer (its text
            // is jq's printing, `null`): it is the NaN it holds. Its instance
            // only matters to `==`, which never runs on a `JqValue`.
            OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() => JqValue::Float(f),
            OwnedValue::NumberLiteral(_, literal) => JqValue::NumberLiteral(literal.into()),
            OwnedValue::String(s) => JqValue::String(s.into_string()),
            OwnedValue::Array(arr) => JqValue::Array(
                arr.into_iter()
                    .map(|v| Self::from_owned_at_depth(v, depth + 1))
                    .collect(),
            ),
            OwnedValue::Object(obj) => JqValue::Object(
                obj.into_iter()
                    .map(|(k, v)| (k, Self::from_owned_at_depth(v, depth + 1)))
                    .collect(),
            ),
        }
    }

    /// [`from_owned`](Self::from_owned)'s checked twin: reports a value
    /// nested past [`MAX_VALUE_TREE_DEPTH`](super::value::MAX_VALUE_TREE_DEPTH)
    /// as an ordinary [`EvalError`] instead of panicking (#1371).
    ///
    /// The panicking form stays for library callers that own their input and
    /// treat over-deep nesting as a bug. The CLI is the opposite case: since
    /// a `def` recurses by evaluation rather than by pre-substituted body
    /// (#1371), an ordinary recursive filter can now build a value deeper
    /// than the ceiling -- `def deep(n): if n == 0 then . else [[deep(n-1)]]
    /// end;` at a few hundred levels -- and taking the whole process down
    /// with a panic for a filter a user simply typed is the failure mode
    /// #1098 established this codebase does not ship.
    ///
    /// Costs nothing extra: the depth is already being carried down the
    /// conversion that has to happen anyway, so this is the same walk with
    /// its assertion turned into a returned error.
    pub fn try_from_owned(owned: OwnedValue) -> Result<Self, EvalError> {
        Self::try_from_owned_at_depth(owned, 0)
    }

    fn try_from_owned_at_depth(owned: OwnedValue, depth: usize) -> Result<Self, EvalError> {
        // The value-tree guard itself, so past 384 levels the native-stack floor decides where
        // one is armed and the refusal is the same uncatchable `resource_limit` (#5554).
        super::value::check_value_tree_depth(depth)?;
        Ok(match owned {
            OwnedValue::Array(arr) => JqValue::Array(
                arr.into_iter()
                    .map(|v| Self::try_from_owned_at_depth(v, depth + 1))
                    .collect::<Result<Vec<_>, _>>()?,
            ),
            OwnedValue::Object(obj) => JqValue::Object(
                obj.into_iter()
                    .map(|(k, v)| Self::try_from_owned_at_depth(v, depth + 1).map(|v| (k, v)))
                    .collect::<Result<ObjectMapOf<_>, _>>()?,
            ),
            // Every scalar arm is exactly `from_owned_at_depth`'s, reached
            // only after the depth check above; kept as one delegation
            // rather than six duplicated arms so the two constructors cannot
            // drift on how a scalar is represented.
            scalar => Self::from_owned_at_depth(scalar, depth),
        })
    }

    // =========================================================================
    // Type checking
    // =========================================================================

    /// Check if this is a lazy cursor reference.
    #[inline]
    pub fn is_cursor(&self) -> bool {
        matches!(self, JqValue::Cursor(_))
    }

    /// Check if this value is null.
    pub fn is_null(&self) -> bool {
        match self {
            JqValue::Null => true,
            JqValue::Cursor(c) => matches!(c.value(), json_null!()),
            _ => false,
        }
    }

    /// Check if this value is "truthy" (not null and not false).
    ///
    /// In jq, only `null` and `false` are falsy. Everything else
    /// (including 0, "", [], {}) is truthy.
    pub fn is_truthy(&self) -> bool {
        match self {
            JqValue::Null => false,
            JqValue::Bool(false) => false,
            JqValue::Cursor(c) => c.value().is_truthy(),
            _ => true,
        }
    }

    /// Get the type name of this value (for error messages).
    pub fn type_name(&self) -> &'static str {
        match self {
            JqValue::Cursor(c) => match c.value() {
                StandardJson::Null => "null",
                StandardJson::Spelled(kind, _) => kind.type_name(),
                StandardJson::Bool(_) => "boolean",
                StandardJson::Number(_) => "number",
                StandardJson::String(_) => "string",
                StandardJson::Array(_) => "array",
                StandardJson::Object(_) => "object",
                StandardJson::Error(_) => "error",
            },
            JqValue::Null => "null",
            JqValue::Bool(_) => "boolean",
            JqValue::Int(_)
            | JqValue::Float(_)
            | JqValue::RawNumber(_)
            | JqValue::NumberLiteral(_) => "number",
            JqValue::String(_) => "string",
            JqValue::Array(_) => "array",
            JqValue::Object(_) => "object",
            JqValue::LazyKeysArray { .. } => "array",
            JqValue::LazyIndexRange(_) => "array",
        }
    }

    // =========================================================================
    // Value accessors (force materialization when needed)
    // =========================================================================

    /// Get as boolean, if this is a boolean value.
    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JqValue::Bool(b) => Some(*b),
            JqValue::Cursor(c) => match c.value() {
                StandardJson::Bool(b) => Some(b),
                _ => None,
            },
            _ => None,
        }
    }

    /// Get as i64, if this is an integer or integer-valued float.
    pub fn as_i64(&self) -> Option<i64> {
        match self {
            JqValue::Int(n) => Some(*n),
            JqValue::Float(f) if (*f - (*f as i64 as f64)).abs() < f64::EPSILON => Some(*f as i64),
            JqValue::NumberLiteral(literal) => {
                OwnedValue::from_number_literal::<JqSemantics>(literal).as_i64()
            }
            JqValue::RawNumber(bytes) => core::str::from_utf8(bytes)
                .ok()
                .and_then(|s| s.parse().ok()),
            JqValue::Cursor(c) => match c.value() {
                StandardJson::Number(n) => n.as_i64().ok(),
                _ => None,
            },
            _ => None,
        }
    }

    /// Get as f64, if this is a number.
    pub fn as_f64(&self) -> Option<f64> {
        match self {
            JqValue::Int(n) => Some(*n as f64),
            JqValue::Float(f) => Some(*f),
            JqValue::NumberLiteral(literal) => {
                OwnedValue::from_number_literal::<JqSemantics>(literal).as_f64()
            }
            JqValue::RawNumber(bytes) => core::str::from_utf8(bytes)
                .ok()
                .and_then(|s| s.parse().ok()),
            JqValue::Cursor(c) => match c.value() {
                StandardJson::Number(n) => n.as_f64().ok(),
                _ => None,
            },
            _ => None,
        }
    }

    /// Get as string reference.
    ///
    /// Returns `Cow` because:
    /// - For `JqValue::String`, returns a borrowed reference
    /// - For `JqValue::Cursor`, may need to unescape into owned string
    pub fn as_str(&self) -> Option<Cow<'_, str>> {
        match self {
            JqValue::String(s) => Some(Cow::Borrowed(s.as_str())),
            JqValue::Cursor(c) => match c.value() {
                StandardJson::String(s) => s.as_str().ok(),
                _ => None,
            },
            _ => None,
        }
    }

    /// Get the length of this value.
    ///
    /// - null: 0 (jq compat)
    /// - string: UTF-8 codepoint count
    /// - array: element count
    /// - object: key count
    /// - other: None (error)
    pub fn length(&self) -> Option<usize> {
        match self {
            JqValue::Null => Some(0),
            JqValue::String(s) => Some(s.chars().count()),
            JqValue::Array(arr) => Some(arr.len()),
            JqValue::Object(obj) => Some(obj.len()),
            // No wildcard covers this case: without this arm,
            // `keys_unsorted | length` reaching `JqValue` directly would
            // silently answer `None` instead of the field count.
            JqValue::LazyKeysArray { fields, collapse } => Some(effective_len(fields, *collapse)),
            // No wildcard covers this case either, for the same reason as
            // `LazyKeysArray` above: without it, `keys_unsorted | length` on
            // an array reaching `JqValue` directly would silently answer
            // `None` instead of `len` (#684).
            JqValue::LazyIndexRange(len) => Some(*len),
            JqValue::Cursor(c) => match c.value() {
                json_null!() => Some(0),
                StandardJson::String(s) => s.as_str().ok().map(|s| s.chars().count()),
                StandardJson::Array(elements) => Some(elements.count()),
                StandardJson::Object(fields) => Some(fields.count()),
                _ => None,
            },
            _ => None,
        }
    }

    /// [`length`](Self::length), refusing a `LazyKeysArray` whose walk hits
    /// a #1194/#1677 malformed member instead of silently returning a count
    /// that omits it (#1974).
    ///
    /// `length()` itself stays infallible -- it has no internal caller in
    /// this crate (every jq-side `length` evaluation goes through the
    /// generic evaluator's own `effective_len_checked`-backed path
    /// already), it's public API surface for external `succinctly::jq`
    /// consumers constructing a `JqValue` directly, and changing its
    /// existing signature would be a breaking change for no internal
    /// benefit. This is an additive sibling instead, mirroring the
    /// `effective_len`/`effective_len_checked` naming convention
    /// `LazyKeysArray`'s own arm already delegates to.
    pub fn length_checked(&self) -> Result<Option<usize>, EvalError> {
        match self {
            JqValue::LazyKeysArray { fields, collapse } => {
                Ok(Some(effective_len_checked(fields, *collapse)?))
            }
            _ => Ok(self.length()),
        }
    }

    // =========================================================================
    // Navigation (for cursor values)
    // =========================================================================

    /// Get the cursor if this is a lazy value.
    #[inline]
    pub fn as_cursor(&self) -> Option<&JsonCursor<'a, W>> {
        match self {
            JqValue::Cursor(c) => Some(c),
            _ => None,
        }
    }

    /// Get the StandardJson value for a cursor, or None if materialized.
    pub fn as_standard_json(&self) -> Option<StandardJson<'a, W>> {
        match self {
            JqValue::Cursor(c) => Some(c.value()),
            _ => None,
        }
    }

    // =========================================================================
    // Materialization
    // =========================================================================

    /// Force full materialization into an OwnedValue.
    ///
    /// This recursively materializes all nested values. Use sparingly -
    /// prefer keeping values as cursors when possible.
    /// `Err` when a string scalar in the tree cannot be decoded (#1247) --
    /// it used to materialize as an empty string, silently replacing the
    /// value with something that compares, sorts and prints as real data.
    ///
    /// # Panics
    ///
    /// Past [`MAX_VALUE_TREE_DEPTH`](super::value::MAX_VALUE_TREE_DEPTH)
    /// levels of nesting (#1021) -- deliberate for a library caller that
    /// treats over-deep nesting as a bug. Use [`try_materialize`](Self::try_materialize)
    /// instead for untrusted-depth input at a CLI-output boundary (#2850).
    pub fn materialize(&self) -> Result<OwnedValue, EvalError> {
        self.materialize_at_depth(0)
    }

    /// Panics past [`MAX_VALUE_TREE_DEPTH`](super::value::MAX_VALUE_TREE_DEPTH)
    /// levels of nesting (#1021, following #1005's precedent).
    fn materialize_at_depth(&self, depth: usize) -> Result<OwnedValue, EvalError> {
        assert_value_tree_depth(depth);
        Ok(match self {
            JqValue::Cursor(c) => cursor_to_owned(c)?,
            JqValue::Null => OwnedValue::Null,
            JqValue::Bool(b) => OwnedValue::Bool(*b),
            JqValue::Int(n) => OwnedValue::Int(*n),
            JqValue::Float(f) => OwnedValue::Float(*f),
            JqValue::RawNumber(bytes) => OwnedValue::from_number_bytes::<JqSemantics>(bytes),
            JqValue::NumberLiteral(literal) => {
                OwnedValue::from_number_literal::<JqSemantics>(literal)
            }
            JqValue::String(s) => OwnedValue::String(s.clone().into()),
            JqValue::Array(arr) => OwnedValue::Array(
                arr.iter()
                    .map(|v| v.materialize_at_depth(depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            JqValue::Object(obj) => OwnedValue::Object(
                obj.iter()
                    .map(|(k, v)| Ok((k.to_owned(), v.materialize_at_depth(depth + 1)?)))
                    .collect::<Result<_, EvalError>>()?,
            ),
            JqValue::LazyKeysArray { fields, collapse } => {
                lazy_keys_array_to_owned(fields, *collapse)?
            }
            JqValue::LazyIndexRange(len) => lazy_index_range_to_owned(*len),
        })
    }

    /// [`materialize`](Self::materialize)'s checked twin: reports a value
    /// nested past [`MAX_VALUE_TREE_DEPTH`](super::value::MAX_VALUE_TREE_DEPTH)
    /// as an ordinary [`EvalError`] instead of panicking (#2850), the same
    /// relationship [`try_from_owned`](Self::try_from_owned) already has to
    /// `from_owned` (#1371) -- this is that fix's own sibling gap, not a new
    /// pattern.
    ///
    /// For a **CLI-output-boundary** call site (`write_output_jq_value`'s
    /// materialize arm, `jq_runner/write_output.rs`; `-e`'s exit-status check was the
    /// other until #7757, which made it read only truthiness) rather
    /// than the evaluator's own hot recursion, where a panic stays deliberate
    /// -- the identical split [`super::eval_generic::check_nesting_depth`]
    /// already draws from [`super::eval_generic::assert_nesting_depth`]
    /// (#1818). Confirmed live: `-e` alone on 500 levels of `[...]`-nested
    /// JSON used to leak Rust's raw panic backtrace to stderr ahead of the
    /// clean, correctly exit-5'd diagnostic `write_output`'s own
    /// `catch_unwind` already produced -- the exit code and final message
    /// were always right, only the extra noise ahead of them was the bug.
    ///
    /// Delegates to `try_cursor_to_owned` for the `Cursor` arm rather than
    /// the panicking `cursor_to_owned` -- the two nested depth budgets
    /// (this one, `MAX_VALUE_TREE_DEPTH`-bounded; that one,
    /// `MAX_NESTING_DEPTH`-bounded, restarting from 0 whenever a `Cursor` is
    /// reached) mirror `materialize_at_depth`'s own split exactly, just with
    /// both sides checked instead of both sides panicking. The shared
    /// container traversal retains the lazy raw-number policy, which
    /// restores internal non-finite markers and preserves plain-float
    /// fallbacks for lenient number spellings. Ordinary JSON number
    /// spellings already agree with `eval_generic::to_owned_cursor`;
    /// the number fallback and depth-error contracts require these policies.
    pub fn try_materialize(&self) -> Result<OwnedValue, EvalError> {
        self.try_materialize_at_depth(0)
    }

    fn try_materialize_at_depth(&self, depth: usize) -> Result<OwnedValue, EvalError> {
        super::value::check_value_tree_depth(depth)?;
        Ok(match self {
            JqValue::Cursor(c) => try_cursor_to_owned(c)?,
            JqValue::Null => OwnedValue::Null,
            JqValue::Bool(b) => OwnedValue::Bool(*b),
            JqValue::Int(n) => OwnedValue::Int(*n),
            JqValue::Float(f) => OwnedValue::Float(*f),
            JqValue::RawNumber(bytes) => OwnedValue::from_number_bytes::<JqSemantics>(bytes),
            JqValue::NumberLiteral(literal) => {
                OwnedValue::from_number_literal::<JqSemantics>(literal)
            }
            JqValue::String(s) => OwnedValue::String(s.clone().into()),
            JqValue::Array(arr) => OwnedValue::Array(
                arr.iter()
                    .map(|v| v.try_materialize_at_depth(depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            JqValue::Object(obj) => OwnedValue::Object(
                obj.iter()
                    .map(|(k, v)| Ok((k.to_owned(), v.try_materialize_at_depth(depth + 1)?)))
                    .collect::<Result<_, EvalError>>()?,
            ),
            JqValue::LazyKeysArray { fields, collapse } => {
                lazy_keys_array_to_owned(fields, *collapse)?
            }
            JqValue::LazyIndexRange(len) => lazy_index_range_to_owned(*len),
        })
    }

    /// Convert to OwnedValue, consuming self.
    ///
    /// More efficient than `materialize()` when you don't need to keep the original.
    /// `Err` for the same reason [`materialize`](Self::materialize) does.
    pub fn into_owned(self) -> Result<OwnedValue, EvalError> {
        self.into_owned_at_depth(0)
    }

    /// Panics past [`MAX_VALUE_TREE_DEPTH`](super::value::MAX_VALUE_TREE_DEPTH)
    /// levels of nesting (#1021, following #1005's precedent).
    fn into_owned_at_depth(self, depth: usize) -> Result<OwnedValue, EvalError> {
        assert_value_tree_depth(depth);
        Ok(match self {
            JqValue::Cursor(c) => cursor_to_owned(&c)?,
            JqValue::Null => OwnedValue::Null,
            JqValue::Bool(b) => OwnedValue::Bool(b),
            JqValue::Int(n) => OwnedValue::Int(n),
            JqValue::Float(f) => OwnedValue::Float(f),
            JqValue::RawNumber(bytes) => OwnedValue::from_number_bytes::<JqSemantics>(bytes),
            JqValue::NumberLiteral(literal) => {
                OwnedValue::from_number_literal_boxed::<JqSemantics>(literal)
            }
            JqValue::String(s) => OwnedValue::String(s.into()), // patchcov: coverage tolerate-line reason="pre-existing zero-hit line; #3191 changed only how its string payload is constructed"
            JqValue::Array(arr) => OwnedValue::Array(
                arr.into_iter()
                    .map(|v| v.into_owned_at_depth(depth + 1))
                    .collect::<Result<_, _>>()?,
            ),
            JqValue::Object(obj) => OwnedValue::Object(
                obj.into_iter()
                    .map(|(k, v)| Ok((k, v.into_owned_at_depth(depth + 1)?)))
                    .collect::<Result<_, EvalError>>()?,
            ),
            JqValue::LazyKeysArray { fields, collapse } => {
                lazy_keys_array_to_owned(&fields, collapse)?
            }
            JqValue::LazyIndexRange(len) => lazy_index_range_to_owned(len),
        })
    }

    // =========================================================================
    // Output (preserves original formatting when possible)
    // =========================================================================

    /// Get the raw bytes for this value if it's a lazy reference.
    ///
    /// Returns `Some(&[u8])` for cursor values and raw numbers, `None` for
    /// materialized values. This allows zero-copy output for pass-through queries.
    pub fn raw_bytes(&self) -> Option<&'a [u8]> {
        match self {
            JqValue::Cursor(c) => c.raw_bytes(),
            JqValue::RawNumber(bytes) => Some(bytes),
            _ => None,
        }
    }

    /// Write this value as JSON to a writer.
    ///
    /// For cursor values, writes the original bytes (preserving formatting).
    /// For materialized values, serializes to JSON.
    ///
    /// This is the preferred way to output JqValue because it preserves
    /// number formatting like `4e4` for cursor values.
    pub fn write_json<Out: core::fmt::Write>(&self, out: &mut Out) -> core::fmt::Result {
        self.write_json_at_depth(out, 0)
    }

    /// Panics past [`MAX_VALUE_TREE_DEPTH`](super::value::MAX_VALUE_TREE_DEPTH)
    /// levels of nesting (#1025) -- `OwnedValue::Array`/`Object` are `pub`
    /// and re-exported from `succinctly::jq`, so any library consumer can
    /// build a deeply-nested `JqValue` (via [`Self::from_owned`], itself
    /// guarded) and hand it to this serializer.
    fn write_json_at_depth<Out: core::fmt::Write>(
        &self,
        out: &mut Out,
        depth: usize,
    ) -> core::fmt::Result {
        assert_value_tree_depth(depth);
        match self {
            JqValue::Cursor(c) => {
                if let Some(bytes) = c.raw_bytes() {
                    // Write raw bytes (preserves original formatting)
                    let s = core::str::from_utf8(bytes).map_err(|_| core::fmt::Error)?;
                    out.write_str(s)
                } else {
                    // Fallback: materialize and serialize. `write_json` has
                    // only `core::fmt::Error` to report with, which carries
                    // no message -- but this branch is unreachable for a
                    // decode failure anyway: it needs a cursor with no raw
                    // byte span, and every JSON string token has one. The
                    // `?` is here so a future shape that *can* fail cannot
                    // silently print a wrong value (#1247).
                    let owned = cursor_to_owned(c).map_err(|_| core::fmt::Error)?;
                    out.write_str(&owned.to_json())
                }
            }
            JqValue::Null => out.write_str("null"),
            JqValue::Bool(true) => out.write_str("true"),
            JqValue::Bool(false) => out.write_str("false"),
            JqValue::Int(n) => write!(out, "{n}"),
            JqValue::Float(f) => {
                if f.is_nan() {
                    out.write_str("null") // JSON doesn't support NaN
                } else if f.is_infinite() {
                    // A computed Infinity has no source literal to echo, so
                    // it renders jq's own DBL_MAX text instead of "null"
                    // (#1087) -- `JqValue` is jq-mode-only (no
                    // `yq_runner.rs` caller exists), so there's no yq
                    // convention to preserve here, unlike `OwnedValue::to_json`'s
                    // mode-generic sibling.
                    out.write_str(infinite_float_preview_text(f.is_sign_negative()))
                } else {
                    write!(out, "{f}")
                }
            }
            JqValue::RawNumber(bytes) => {
                // Write raw bytes directly (preserves formatting like "4e4")
                let s = core::str::from_utf8(bytes).map_err(|_| core::fmt::Error)?;
                out.write_str(s)
            }
            JqValue::NumberLiteral(literal) => out.write_str(literal),
            JqValue::String(s) => {
                out.write_char('"')?;
                write_json_body_jq(out, s)?;
                out.write_char('"')
            }
            JqValue::Array(arr) => {
                out.write_char('[')?;
                for (i, v) in arr.iter().enumerate() {
                    if i > 0 {
                        out.write_char(',')?;
                    }
                    v.write_json_at_depth(out, depth + 1)?;
                }
                out.write_char(']')
            }
            JqValue::Object(obj) => {
                out.write_char('{')?;
                for (i, (k, v)) in obj.iter().enumerate() {
                    if i > 0 {
                        out.write_char(',')?;
                    }
                    // Write key. This used to escape only `"` and `\`, which
                    // let a control character in a key through raw and so
                    // emitted invalid JSON; keys take the same convention as
                    // values.
                    out.write_char('"')?;
                    write_json_body_jq(out, k)?;
                    out.write_str("\":")?;
                    v.write_json_at_depth(out, depth + 1)?;
                }
                out.write_char('}')
            }
            // Genuinely lazy: each key's raw bytes come straight from its
            // cursor — already a valid, already-escaped JSON string token —
            // so this never allocates a `String` per key, unlike
            // `JqValue::Object`/`Array` above.
            JqValue::LazyKeysArray { fields, collapse } => {
                out.write_char('[')?;
                let mut first = true;
                let mut cursors = DistinctKeyCursors::new(fields, *collapse);
                for (key, key_cursor) in cursors.by_ref() {
                    // #1679: a key the format's grammar never allowed at all
                    // (a #1194-shaped key, e.g. a bare numeric JSON key) is
                    // not an already-quoted JSON string token -- writing its
                    // raw bytes verbatim would produce invalid JSON
                    // (`{123:1}` becoming `[123]` instead of raising).
                    // `write_json` has only `core::fmt::Error` to report
                    // with (no message), matching `JqValue::Cursor`'s own
                    // `cursor_to_owned(c).map_err(|_| core::fmt::Error)?`
                    // above.
                    if !matches!(key, StandardJson::String(_)) {
                        return Err(core::fmt::Error);
                    }
                    if !first {
                        out.write_char(',')?;
                    }
                    first = false;
                    match key_cursor.raw_bytes() {
                        Some(bytes) => {
                            let s = core::str::from_utf8(bytes).map_err(|_| core::fmt::Error)?;
                            out.write_str(s)?;
                        }
                        // Defensive fallback; JSON string-token keys are
                        // always given a text range by the semi-index, so
                        // this is not expected to be reached (#5864: it used
                        // to write `""` for a key that would not decode;
                        // every other site in the #1247 routing raises).
                        None => write_key_decoded(out, &key)?,
                    }
                }
                // #1956: matches `eval_generic.rs`'s own
                // `distinct_key_cursors_checked`/`keys_are_well_formed`,
                // which both check this via `is_malformed()`.
                if cursors.is_malformed() {
                    return Err(core::fmt::Error);
                }
                out.write_char(']')
            }
            // Genuinely lazy, same convention as `LazyKeysArray` above: no
            // `Vec<OwnedValue::Int>` ever built, just digits written
            // straight to `out` (#684).
            JqValue::LazyIndexRange(len) => {
                out.write_char('[')?;
                for i in 0..*len {
                    if i > 0 {
                        out.write_char(',')?;
                    }
                    write!(out, "{i}")?;
                }
                out.write_char(']')
            }
        }
    }

    /// Convert this value to a JSON string.
    ///
    /// For cursor values, returns the original bytes as a string.
    /// For materialized values, serializes to JSON.
    pub fn to_json_string(&self) -> String {
        let mut out = String::new();
        // Writing to a `String` itself can't fail, but `write_json` can --
        // a `LazyKeysArray` malformed per #1194/#1677 returns `Err` after
        // `out` already holds a truncated fragment (#1956; see
        // `write_json_at_depth`'s own doc comment). No caller of this
        // function today needs to distinguish "well-formed" from
        // "truncated on error", so the `Err` is intentionally discarded --
        // just not for the reason the old comment gave.
        let _ = self.write_json(&mut out);
        out
    }
}

/// Materialize a `JqValue::LazyKeysArray` into the `Vec<String>` array it
/// would have been all along — the escape hatch for consumers that need a
/// materialized value (`sort_keys`, color output, etc.).
fn lazy_keys_array_to_owned<W: Clone + AsRef<[u64]>>(
    fields: &crate::json::light::JsonFields<'_, W>,
    collapse: bool,
) -> Result<OwnedValue, EvalError> {
    let mut keys = Vec::new();
    // #1679: mirrors `effective_keys`'s pattern exactly -- a non-string key
    // (#1194) now raises instead of silently dropping the field, and the
    // walk's post-exhaustion `ended_unpaired()` catches the other #1194
    // shape (a trailing key with no paired value) that a mid-loop check
    // alone can't see.
    let mut cursors = DistinctKeyCursors::new(fields, collapse);
    for (key, _) in cursors.by_ref() {
        // A key that will not *decode* is preserved via its raw source span
        // rather than raised on (#1247/#1642), matching
        // `length`/`keys_unsorted`/`.`.
        let Some(s) = key_display_string(&key) else {
            return Err(fields.malformed_member_error());
        };
        keys.push(OwnedValue::String(s.into()));
    }
    // #1956: matches `eval_generic.rs`'s own `distinct_key_cursors_checked`/
    // `keys_are_well_formed`, which both check this via `is_malformed()`.
    if cursors.is_malformed() {
        return Err(fields.malformed_member_error());
    }
    Ok(OwnedValue::array_from(keys))
}

/// Materialize a `JqValue::LazyIndexRange` into the `[0, 1, ..., len-1]`
/// array it would have been all along (#684) — the escape hatch for
/// consumers that need a materialized value.
fn lazy_index_range_to_owned(len: usize) -> OwnedValue {
    OwnedValue::Array((0..len).map(|i| OwnedValue::Int(i as i64)).collect())
}

/// Convert a JsonCursor to an OwnedValue through the shared container walk.
///
/// The existing evaluator-facing contract panics at MAX_NESTING_DEPTH;
/// malformed values still return decode errors. Keep this distinct from the
/// checked CLI boundary below and the generic evaluator's uncatchable depth
/// error. Each cursor starts its depth budget at zero (#998, #2850, #2868).
fn cursor_to_owned<W: Clone + AsRef<[u64]>>(
    cursor: &JsonCursor<'_, W>,
) -> Result<OwnedValue, EvalError> {
    super::eval_generic::to_owned_cursor_with::<_, JqSemantics>(
        cursor,
        |depth| {
            super::eval_generic::assert_nesting_depth(depth);
            Ok(())
        },
        |_, value| cursor_number_to_owned(value),
    )
}

/// Checked CLI-boundary twin: the same traversal and number policy, with a
/// catchable depth error rather than a panic (#2850).
fn try_cursor_to_owned<W: Clone + AsRef<[u64]>>(
    cursor: &JsonCursor<'_, W>,
) -> Result<OwnedValue, EvalError> {
    super::eval_generic::to_owned_cursor_with::<_, JqSemantics>(
        cursor,
        super::eval_generic::check_nesting_depth,
        |_, value| cursor_number_to_owned(value),
    )
}

/// #2868: ordinary JSON number spellings agree with the generic conversion,
/// but internal NaN/infinity markers and lenient numeric fallbacks do not.
/// Keep raw-byte conversion for both lazy entry points; every other scalar
/// shares the generic conversion's identical value/error behavior.
fn cursor_number_to_owned<W: Clone + AsRef<[u64]>>(
    value: &StandardJson<'_, W>,
) -> Option<OwnedValue> {
    match value {
        StandardJson::Number(number) => Some(OwnedValue::from_json_number::<JqSemantics>(number)),
        _ => None,
    }
}

// ============================================================================
// From implementations
// ============================================================================

/// A `JqValue` is not torn down iteratively: its own arrays are plain `Vec`s, and
/// only the owned tree (#5782) can be built millions of levels deep.
impl<W> crate::jq::Teardown for JqValue<'_, W> {}

impl<W> From<bool> for JqValue<'_, W> {
    fn from(b: bool) -> Self {
        JqValue::Bool(b)
    }
}

impl<W> From<i64> for JqValue<'_, W> {
    fn from(n: i64) -> Self {
        JqValue::Int(n)
    }
}

impl<W> From<f64> for JqValue<'_, W> {
    fn from(f: f64) -> Self {
        JqValue::Float(f)
    }
}

impl<W> From<String> for JqValue<'_, W> {
    fn from(s: String) -> Self {
        JqValue::String(s)
    }
}

impl<W> From<&str> for JqValue<'_, W> {
    fn from(s: &str) -> Self {
        JqValue::String(s.to_string())
    }
}

/// Write `key` as a quoted JSON string by decoding it, for a key whose cursor has no text range
/// to copy verbatim. A key that will not decode raises (`core::fmt::Error`, the only error
/// `write_json` has) instead of rendering as `""` (#5864).
fn write_key_decoded<W: core::fmt::Write, V>(
    out: &mut W,
    key: &StandardJson<'_, V>,
) -> core::fmt::Result {
    let StandardJson::String(k) = key else {
        return Err(core::fmt::Error);
    };
    let s = k.as_str().map_err(|_| core::fmt::Error)?;
    out.write_char('"')?;
    write_json_body_jq(out, &s)?;
    out.write_char('"')
}

#[cfg(test)]
mod tests;
