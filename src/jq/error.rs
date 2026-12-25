//! Evaluation errors, and the jq-compatible wording of their messages.
//!
//! Since #158 bound the raised value as `catch`'s input, an evaluator-internal
//! error's message text is readable from a filter, so the wording is part of
//! the observable surface — `try f catch (if test("Cannot index") then … end)`
//! is a real jq idiom. #356 moved `EvalError` here and gave every message jq
//! defines a named constructor, so the vocabulary is enumerable in one place
//! instead of being inlined at ~300 raise sites across the two evaluators
//! (which is how they drifted from each other as well as from jq).
//!
//! Every constructor below reproduces jq-1.7.1 byte for byte; the expectations
//! are captured from the pinned binary into `tests/data/jq-error-messages.tsv`
//! and asserted by `tests/jq_error_message_tests.rs`. Errors with no jq
//! analogue (succinctly extensions, and builtins jq does not have) keep using
//! [`EvalError::new`] with their own wording.

#[cfg(not(test))]
use alloc::borrow::ToOwned;
#[cfg(not(test))]
use alloc::format;
#[cfg(not(test))]
use alloc::string::String;

use super::eval::EvalTag;
use super::parser::floor_char_boundary;
use super::stream::{stream_owned_value_json, stream_owned_value_json_jq};
use super::value::OwnedValue;

/// Error that occurs during evaluation.
#[derive(Debug, Clone, PartialEq)]
pub struct EvalError {
    pub message: String,

    /// Either the raw payload of `error(v)`, or a tag for one of the
    /// "never suppressed by `?`/`try`/`catch`" error classes that used to be
    /// recognized only by matching `message` against a fixed set of string
    /// literals/prefixes/suffixes (#1840). That string-matching classifier
    /// already produced two real bugs from the same root cause: #1660 (a
    /// user's own `error("invalid escape sequence")` was wrongly forced
    /// uncatchable) and #1813 (a dynamic message didn't match any literal in
    /// the list, so it was wrongly left catchable). [`ErrorKind`]'s variants
    /// are checked directly instead.
    ///
    /// `None` for errors raised internally by the evaluator with no special
    /// classification (ordinary type errors and friends). jq models those as
    /// string errors, so [`EvalError::payload`] falls back to `message`
    /// wrapped in [`OwnedValue::String`].
    ///
    /// The CLI reads [`EvalError::payload_is_not_a_string`] for a second
    /// purpose: jq appends `(not a string)` to an uncaught diagnostic when
    /// the raised value is not a string, which only the payload can decide —
    /// `message` has already lost the distinction (#355).
    pub value: EvalErrorPayload,
}

/// [`EvalError::value`]'s type: a value, a classification tag, or neither.
///
/// `error(v)`'s raw payload and a "this message always means X" tag are
/// mutually exclusive in practice — every constructor that sets one never
/// sets the other — so folding both into one field costs nothing extra
/// size-wise over the `Option<OwnedValue>` this replaces:
/// `size_of::<EvalErrorPayload>()` measures identical to
/// `size_of::<Option<OwnedValue>>()`, because `OwnedValue`'s discriminant
/// already has spare niche capacity beyond `Option`'s single "empty" state.
/// A plain extra tag *field* on `EvalError` was tried once instead and
/// reverted (see the `#[cfg(test)]` regression tests
/// `eval_error_payload_is_no_larger_than_the_option_it_replaces`/
/// `eval_error_size_is_pinned_for_the_1021_stack_overflow_fix` below for why
/// that mattered) — this enum avoids that cost entirely by riding along in
/// the space `Option<OwnedValue>` already used.
#[derive(Debug, Clone, PartialEq)]
pub enum EvalErrorPayload {
    /// No structured payload -- an ordinary internal error, unclassified.
    /// [`EvalError::payload`] falls back to the message string for this
    /// variant.
    None,
    /// The raw value `error(v)` raised, verbatim -- see
    /// [`EvalError::from_value_with`].
    Value(OwnedValue),
    /// A classification tag in place of a payload -- see [`ErrorKind`].
    Kind(ErrorKind),
}

/// A classification [`EvalError::value`] can carry instead of a real payload
/// — see [`EvalErrorPayload::Kind`].
///
/// Every variant here means "never
/// suppressed by `?`, never handed to a `catch` handler" at some scope; the
/// exact scope differs per [`EvalError::is_decode_failure`]/
/// [`EvalError::is_invalid_path_expression`]/
/// [`EvalError::is_untracked_navigation_error`]'s own doc comments.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ErrorKind {
    /// See [`EvalError::is_decode_failure`] -- always uncatchable.
    DecodeFailure,
    /// See [`EvalError::is_invalid_path_expression`] -- always uncatchable.
    InvalidPathExpression,
    /// See [`EvalError::is_untracked_navigation_error`] -- ordinarily
    /// catchable, with one narrow bare-postfix-`?` exception.
    UntrackedNavigation,
    /// See [`EvalError::is_resource_limit`] -- always uncatchable (#2132, #8370).
    /// An evaluator-imposed cap (`MAX_RANGE_TOTAL`, `MAX_LOOP_ROUNDS`,
    /// `WHILE_UNTIL_MAX_STEPS`,
    /// `REDUCE_FOREACH_MAX_STEPS`, `repeat`'s `MAX_ITERATIONS`,
    /// `MAX_EVAL_FRAMES`, `transpose`'s output cap, `eval`'s nesting limit,
    /// and succinctly's own OOM/capacity guards for `combinations`,
    /// computed-index expansion, string repetition, and array growth) that has
    /// no jq counterpart, so no `?`/`try` can have been written to expect it.
    ResourceLimit,
    /// See [`EvalError::is_guessed_path_refusal`] -- always uncatchable, in
    /// path and value position alike (#3267).
    GuessedPathRefusal,
    /// See [`EvalError::is_update_collapse`] -- an internal signal, never
    /// user-visible (#3663).
    UpdateCollapse,
    /// See [`EvalError::is_output_encoder`] -- raised by the `-o=<format>` encoder stage (#6923),
    /// which yq runs while it prints, so the results before it are still printed.
    OutputEncoder,
}

/// A stream terminator: what ended a sequence of outputs when it wasn't
/// simple exhaustion.
///
/// Carried by `QueryResult::Partial`/`GenericResult::Partial` (#400, #494)
/// alongside whatever outputs the stream produced before terminating, so a
/// mid-stream `error(...)` or `break $label` no longer discards the prefix
/// that came before it.
#[derive(Debug, Clone)]
pub enum Control {
    Error(EvalError),
    Break(String),
    /// `halt`/`halt_error(n)`: exit the whole process with this code. Unlike
    /// `Error`/`Break`, this must NOT be caught by `try`/`catch` or
    /// `label`/`break` (confirmed against real jq: both bypass it entirely) —
    /// carried as its own variant rather than reusing `Error` so those two
    /// handlers' existing `other => other` fallthrough passes it through
    /// unchanged without needing to special-case it.
    Halt(i32),
}

/// How an owned-evaluation helper's expression stopped: a genuine error that
/// `try`/`catch` may handle and `?` may suppress, a `break $label` unwinding
/// to some enclosing `label` (#824), or a `halt` that nothing may catch
/// (#791).
///
/// This is the error type of `result_to_owned_full`, `eval_owned_multi` and the
/// other `eval.rs` helpers that evaluate a sub-expression to owned values. An
/// earlier design smuggled a halt through [`EvalError`] behind a marker field,
/// which made correctness opt-in at every call site: the natural
/// `Err(e) => QueryResult::Error(e)` silently turned a halt into a catchable
/// error, and review kept finding missed sites. Carrying the two cases as
/// distinct variants makes that mistake unrepresentable — an `EvalError` can
/// no longer *be* a halt, so only an explicit wildcard arm can misroute one.
/// `Break` was added later for the same reason: before #824, every consumer
/// of this type had no choice but to fold a `Control::Break` it received into
/// a synthetic `EvalError::new("break $label not in label")` — correct only
/// when nothing outside actually catches it, and wrong (loud, wrongly-worded,
/// wrongly-exit-coded) whenever a matching `label` sits further out, e.g.
/// across a `path(...)` call boundary. `eval_owned_multi`/
/// `eval_owned_multi_first` and `resolve_node`'s own arms (in `eval.rs`)
/// were the first to propagate a real `Break`, for `path()` and the
/// computed-key path this type also drives for `=`/`|=`/`del()`. `#833`
/// closed the far broader remaining gap: `result_to_owned_full` and
/// `eval_owned_expr` (used by builtins' argument evaluation, not just path
/// context) now propagate a *bare* unmatched `Break` too (#575's
/// precedent: a `_ctrl`-suffixed twin that preserves [`Control`] losslessly
/// exists at the few call sites that need it -- today `eval_owned_expr_ctrl_full`,
/// and `eval_owned_expr_full` beneath it keeps a trailing `Control` beside the
/// value rather than dropping it, #1559). One shape was open: when the
/// argument generator produces one or more values *before* breaking/erroring
/// (`QueryResult::Partial`), the helper took the first value and dropped the
/// trailing escape (#1164). `result_to_owned_full` now hands that trailing
/// `Control` back beside the value, for each caller to re-wrap around its own
/// successful result; see its own doc comment in `eval.rs` for the rationale.
///
/// Consumers should write `Err(EvalEscape::Error(e))` for the catchable case
/// and let everything else flow through the `From` conversions into
/// `QueryResult`/[`Control`], which preserve `Halt`/`Break` by construction.
/// Never write `Err(_) => …-that-discards` — that is the one remaining way to
/// lose a halt or a break addressed to an outer label.
#[derive(Debug, Clone, PartialEq)]
pub enum EvalEscape {
    /// A genuine evaluation error — catchable by `try`/`catch`, suppressible
    /// by `?`.
    Error(EvalError),
    /// `break $label`, still looking for a `label $label` to catch it (#824,
    /// #833). A consumer that has not been specifically updated to
    /// propagate this converts it to a synthetic "break $label not in
    /// label" `Error` instead — see this type's own doc comment for which
    /// consumers still do that.
    Break(String),
    /// `halt`/`halt_error(n)`: exit the whole process with this code. Must
    /// reach the CLI unconditionally; never catchable, never suppressible.
    Halt(i32),
}

impl From<EvalError> for EvalEscape {
    fn from(e: EvalError) -> Self {
        Self::Error(e)
    }
}

impl From<EvalError> for Control {
    fn from(e: EvalError) -> Self {
        Self::Error(e)
    }
}

impl From<Control> for EvalEscape {
    fn from(control: Control) -> Self {
        match control {
            Control::Error(e) => Self::Error(e),
            Control::Break(label) => Self::Break(label),
            Control::Halt(code) => Self::Halt(code),
        }
    }
}

impl From<EvalEscape> for Control {
    fn from(escape: EvalEscape) -> Self {
        match escape {
            EvalEscape::Error(e) => Self::Error(e),
            EvalEscape::Break(label) => Self::Break(label),
            EvalEscape::Halt(code) => Self::Halt(code),
        }
    }
}

/// The length in bytes from which jq leaves the key out of `Cannot index <type> with string`
/// (#5817): a 29-byte key is quoted whole, a 30-byte one is not (jq 1.7.1, `[1] | .[$k]`).
const LONG_INDEX_KEY: usize = 30;

/// jq truncates values embedded in error messages to a fixed-width buffer
/// (`jv_dump_string_trunc` with `char errbuf[15]`): a JSON dump of at most
/// `DUMP_BUDGET` bytes is used verbatim, anything longer keeps its first
/// `DUMP_KEEP` bytes and gains a `...` suffix.
const DUMP_BUDGET: usize = 14;
const DUMP_KEEP: usize = 11;

/// #2179: the `path()`-family "Invalid path expression..." messages don't
/// share `DUMP_BUDGET`/`DUMP_KEEP` with the `<type> (<dump>)`-shaped ones
/// above -- confirmed by reading jq 1.7.1's C source (`execute.c`), not
/// assumed: `PATH_END`'s `Invalid path expression with result %s` and the
/// `INDEX`/`EACH` "near attempt to..." messages all call
/// `jv_dump_string_trunc` with `char errbuf[30]` (`objbuf[30]` for
/// `near_access`'s *container* argument specifically -- its *element*/key
/// argument still uses `char keybuf[15]`, i.e. the narrow `DUMP_KEEP` above,
/// unchanged). `errbuf[30]` gives `DUMP_BUDGET_WIDE` = 29, `DUMP_KEEP_WIDE`
/// = 26 by the identical `bufsize - 1`/`bufsize - 4` arithmetic
/// `jv_dump_string_trunc` uses for every buffer size. Live-verified against
/// the pinned jq 1.7.1 oracle for all three message shapes (a 26-byte-kept
/// dump for the wide ones, an unchanged 11-byte-kept dump for
/// `near_access`'s own element argument).
const DUMP_BUDGET_WIDE: usize = 29;
const DUMP_KEEP_WIDE: usize = 26;

/// jq 1.8.2's `@urid` error truncates the dump of the string it names to the same 29 bytes as
/// [`DUMP_BUDGET_WIDE`], but keeps 25 of them and ends on the dump's own closing quote after the
/// `...` (#6726, [`EvalError::urid_not_a_valid_uri_encoding`]).
const URID_DUMP_BUDGET: usize = 29;
const URID_DUMP_KEEP: usize = 25;

/// A value's JSON dump, truncated the way jq truncates it.
///
/// Unlike jq — which builds the entire dump with `jv_dump_string` and then
/// discards all but `DUMP_BUDGET` bytes of it — this streams into a
/// [`PreviewSink`] and stops as soon as the answer is settled, so previewing a
/// mismatched 100 MB operand copies 14 bytes rather than the whole document
/// (#358).
///
/// It streams via [`stream_owned_value_json_jq`] — the jq-convention writer from
/// [`super::escape`] — rather than the `StreamableValue` impl, which escapes the
/// way `yq` does. The two differ at `\b`, `\f` and DEL, which a jq error message
/// has to render jq's way. (#358 used the `StreamableValue` impl here because it
/// was the only writer that left C1 raw; #385 fixed the C1 handling everywhere
/// and split the two conventions apart, so the correct writer is now available
/// by name.)
///
/// Where the cut falls: jq 1.7.1 cuts at a byte offset and can therefore split a
/// multi-byte character, which building the message as a `jv` string turns
/// into one U+FFFD. jq 1.8 fixed that (jqlang/jq#3249, "should not break Unicode
/// characters"): the cut moves back to the character start. The sink does the
/// same and [`dump_truncated_at`] writes no replacement (#7524); the budget stays
/// 1.7.1's, as the wider previews of jq 1.8.2 (jqlang/jq#3478) are not adopted —
/// see `docs/compliance/jq/limitations.md`.
///
/// jq-pinned shim (#1055): delegates to [`dump_truncated_with`] fixed at
/// [`EvalTag::Jq`]. Migrate a call site to `dump_truncated_with(S::TAG, ..)`
/// once `S: EvalSemantics` is in scope there; this shim (and [`describe`]
/// below) can be deleted once every call site has moved.
fn dump_truncated(value: &OwnedValue) -> String {
    dump_truncated_with(EvalTag::Jq, value)
}

/// Mode-aware value preview (#1055): yq mode echoes a `NumberLiteral`
/// verbatim, the same as every other yq-mode output path (`tostring`,
/// `@json`, ...), instead of reformatting it via jq's rules --
/// `stream_owned_value_json` is #1008's own yq real-output convention,
/// reused here exactly as-is (not a bespoke error-message variant): no new
/// formatter is needed, only a dispatch. Both modes still share the same
/// truncation budget and boundary-snapping behavior below.
pub(crate) fn dump_truncated_with(tag: EvalTag, value: &OwnedValue) -> String {
    dump_truncated_at(tag, value, DUMP_BUDGET, DUMP_KEEP)
}

/// #2179's wide sibling of [`dump_truncated`], for the `path()`-family
/// "Invalid path expression..." messages -- jq-pinned shim (#1055), same
/// shape and same eventual `S::TAG` migration as [`dump_truncated`] itself.
fn dump_truncated_wide(value: &OwnedValue) -> String {
    dump_truncated_wide_with(EvalTag::Jq, value)
}

/// Mode-aware sibling of [`dump_truncated_wide`] (#1055): see
/// [`dump_truncated_with`]'s doc comment -- the same dispatch, just at
/// [`DUMP_BUDGET_WIDE`]/[`DUMP_KEEP_WIDE`] instead.
fn dump_truncated_wide_with(tag: EvalTag, value: &OwnedValue) -> String {
    dump_truncated_at(tag, value, DUMP_BUDGET_WIDE, DUMP_KEEP_WIDE)
}

/// The truncation logic [`dump_truncated_with`]/[`dump_truncated_wide_with`]
/// share, parameterized on the `(budget, keep)` pair jq's own
/// `jv_dump_string_trunc` derives from its caller's buffer size (`bufsize -
/// 1`/`bufsize - 4` respectively -- see [`DUMP_KEEP_WIDE`]'s own doc
/// comment for the arithmetic).
fn dump_truncated_at(tag: EvalTag, value: &OwnedValue, budget: usize, keep: usize) -> String {
    let mut sink = PreviewSink::new(budget);
    // The sink stops the writer once the dump is known to exceed the budget;
    // writing into a `String` cannot fail for any other reason, so the returned
    // `Result` carries nothing `sink.overflowed` has not already recorded.
    let _ = stream_value_preview(tag, value, &mut sink);
    if !sink.overflowed {
        return sink.buf;
    }
    // #7524: jq 1.7.1 copies `keep` bytes, so a split character became one U+FFFD in its message
    // (#6434 matched that); jq 1.8 backs the cut up to the character start instead (jqlang/jq#3249)
    // and writes nothing in its place. yq never cuts a value in its messages; the yq-mode messages
    // that do are jq's convention (the shims above), so the rule is one.
    sink.truncate_to(keep);
    sink.buf.push_str("...");
    sink.buf
}

/// The one dispatch every `EvalTag`-aware preview call site shares (#1055):
/// jq's error-message convention, or yq's real-output one reused as-is (see
/// [`dump_truncated_with`]'s doc comment for why no bespoke yq formatter is
/// needed). Factored out so [`dump_truncated_with`] and
/// [`EvalError::from_value_with`] can't drift apart on it.
fn stream_value_preview<W: core::fmt::Write>(
    tag: EvalTag,
    value: &OwnedValue,
    out: &mut W,
) -> core::fmt::Result {
    match tag {
        EvalTag::Jq => stream_owned_value_json_jq(value, out),
        EvalTag::Yq => stream_owned_value_json(value, out, 0, 0, ' ', false),
    }
}

/// A [`core::fmt::Write`] sink that keeps the first `cap` bytes written to it and
/// then stops the writer, so [`dump_truncated`] costs a constant amount of work
/// however large the offending value is.
///
/// Two details carry the bound and the safety:
///
/// * It clamps the copy even within a *single* oversized `write_str`. A long
///   JSON string arrives from the streaming writer as one span, so clamping the
///   copy — not just refusing later writes — is what actually bounds the work.
/// * `buf` stays valid UTF-8: an oversized span is cut back to a `char`
///   boundary. jq 1.7.1's `strncpy` keeps the split bytes, which its message then
///   holds as one U+FFFD; jq 1.8 and [`dump_truncated_at`] drop them (#7524).
struct PreviewSink {
    /// The retained prefix; never longer than `cap`, always valid UTF-8.
    buf: String,
    /// Byte budget for `buf`.
    cap: usize,
    /// Whether anything was dropped — i.e. the dump was longer than `cap`.
    overflowed: bool,
}

impl PreviewSink {
    fn new(cap: usize) -> Self {
        Self {
            buf: String::with_capacity(cap),
            cap,
            overflowed: false,
        }
    }

    /// Cut `buf` back to at most `len` bytes, on a `char` boundary.
    fn truncate_to(&mut self, len: usize) {
        let want = len.min(self.buf.len());
        let cut = floor_char_boundary(&self.buf, want, 0);
        self.buf.truncate(cut);
    }
}

impl core::fmt::Write for PreviewSink {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let room = self.cap - self.buf.len();
        if s.len() <= room {
            self.buf.push_str(s);
            return Ok(());
        }
        // More arrived than fits: take what we can, on a boundary, and stop the
        // traversal — nothing further can change the preview.
        let cut = floor_char_boundary(s, room, 0);
        self.buf.push_str(&s[..cut]);
        self.overflowed = true;
        Err(core::fmt::Error)
    }
}

/// How jq names a value in an error message: `number (1)`, `string ("ab")`.
///
/// jq-pinned shim (#1055): see [`dump_truncated`]'s doc comment.
fn describe(value: &OwnedValue) -> String {
    describe_with(EvalTag::Jq, value)
}

/// Mode-aware sibling of [`describe`] (#1055): see [`dump_truncated_with`].
fn describe_with(tag: EvalTag, value: &OwnedValue) -> String {
    format!(
        "{} ({})",
        value.type_name(),
        dump_truncated_with(tag, value)
    )
}

/// Go-`%q`-style raw-byte quoting for [`EvalError::urid_invalid_escape`] (#1216): `strconv.Quote`
/// over bytes that may not be UTF-8, each byte of a bad or truncated sequence as `\xHH`. One
/// definition with the `-p uri` input format's error (#6925): it used to quote a valid character
/// with Rust's `Debug`, which writes a control character as `\u{1}` where Go writes `\x01`.
fn quote_bytes_go_style(raw: &[u8]) -> String {
    super::eval::go_quote_bytes(raw)
}

/// The binary operators jq names in arithmetic error messages.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Subtract,
    Multiply,
    Divide,
    Modulo,
}

impl BinOp {
    /// jq's past participle for this operator. Note `%` reports itself as
    /// division: `1 % "a"` is "cannot be divided (remainder)".
    fn participle(self) -> &'static str {
        match self {
            Self::Add => "added",
            Self::Subtract => "subtracted",
            Self::Multiply => "multiplied",
            Self::Divide => "divided",
            Self::Modulo => "divided (remainder)",
        }
    }
}

impl EvalError {
    /// Create a new evaluation error with a message.
    ///
    /// The error carries no structured payload, so `catch` sees the message as
    /// a string. Use [`EvalError::from_value`] for `error(v)`, where jq
    /// preserves `v` verbatim.
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
            value: EvalErrorPayload::None,
        }
    }

    /// Create an error tagged with a classification [`ErrorKind`] instead of
    /// a real payload (#1840) -- the base constructor for
    /// [`Self::decode_failure`]/[`Self::colliding_display_key`]/
    /// [`Self::invalid_path_expression`]/
    /// [`Self::invalid_path_expression_near_access`]/
    /// [`Self::invalid_path_expression_near_iterate`], the same way
    /// [`Self::new`] is the base for every plain, unclassified error.
    fn with_kind(message: impl Into<String>, kind: ErrorKind) -> Self {
        Self {
            message: message.into(),
            value: EvalErrorPayload::Kind(kind),
        }
    }

    /// Create an error that raises `value` as its payload, as `error(v)` does.
    ///
    /// The message renders `value` the way jq reports it: a string payload is
    /// used as-is (`error("boom")` reports `boom`, not `"boom"`), anything else
    /// is serialized via the jq-error-message convention (`stream_owned_value_json_jq`,
    /// the same one `describe`/`dump_truncated` use — not [`OwnedValue::to_json`],
    /// whose RFC-8259-safe `null` for a non-finite float is wrong here: `error(infinite)`
    /// reports jq's real `DBL_MAX` text, not `null` (#930)). Unlike `dump_truncated`,
    /// this has no length budget — `error(v)`'s message is the whole value, verbatim,
    /// same as real jq.
    ///
    /// jq-pinned shim (#1055): delegates to [`EvalError::from_value_with`]
    /// fixed at `EvalTag::Jq` — use that constructor directly once
    /// `S: EvalSemantics` is in scope at the call site.
    pub fn from_value(value: OwnedValue) -> Self {
        Self::from_value_with(EvalTag::Jq, value)
    }

    /// Mode-aware sibling of [`EvalError::from_value`] (#1055): yq mode
    /// echoes a `NumberLiteral` verbatim here too, matching `.a | tostring`
    /// on the same value instead of reformatting it via jq's rules.
    pub fn from_value_with(tag: EvalTag, value: OwnedValue) -> Self {
        let message = match &value {
            OwnedValue::String(s) => s.as_str().to_owned(),
            other => {
                let mut message = String::new();
                let _ = stream_value_preview(tag, other, &mut message);
                message
            }
        };
        Self {
            message,
            value: EvalErrorPayload::Value(value),
        }
    }

    /// The value this error raises, as `catch` should see it.
    ///
    /// Errors from `error(v)` return `v` unchanged; internal errors (no
    /// payload, or a [`ErrorKind`] classification tag) return their message
    /// as a string, matching how jq raises them.
    pub fn payload(self) -> OwnedValue {
        match self.value {
            EvalErrorPayload::Value(v) => v,
            EvalErrorPayload::None | EvalErrorPayload::Kind(_) => {
                OwnedValue::String(self.message.into())
            }
        }
    }

    /// Whether the raised payload was something other than a string.
    ///
    /// Drives jq's `(not a string)` marker on an uncaught error. Internal
    /// errors (no payload, or a classification tag) are message-shaped and
    /// therefore never flagged.
    pub fn payload_is_not_a_string(&self) -> bool {
        matches!(&self.value, EvalErrorPayload::Value(v) if !matches!(v, OwnedValue::String(_)))
    }

    /// Create a type error.
    ///
    /// This is succinctly's own wording, kept for the error sites that have no
    /// jq counterpart. Anything jq also reports should use one of the named
    /// constructors below instead, so it matches byte for byte.
    pub fn type_error(expected: &str, got: &str) -> Self {
        Self::new(format!("expected {expected}, got {got}"))
    }

    // ===== jq message shapes ============================================
    //
    // Grouped by sentence shape rather than by call site, because jq reuses
    // one sentence across many operations: `.a`, `.a = 1`, `del(.a)`,
    // `getpath(["a"])` and `. as {a:$a}` all report "Cannot index … with
    // string \"a\"".

    /// The decode failure standing in for a `Cannot index ...` whose
    /// container is a value the index could not read -- a malformed nested
    /// number (`1.2.3`, #3222) or keyword (`tru`, #3035), whose
    /// `DocumentValue::type_name` is the internal `"error"`, a name no jq
    /// value has.
    ///
    /// jq rejects such a document at parse time, so indexing into the value
    /// raises the document fault, which `try` does not catch, instead of a
    /// type error naming `"error"`. The routes with the value to hand raise
    /// its own reason ahead of `?` (`index_object_by_name`,
    /// `index_one_generic`); this catches every other route that builds
    /// the error from the type name alone.
    fn unreadable_container(container_type: &str) -> Option<Self> {
        (container_type == "error").then(|| Self::decode_failure("malformed value in document"))
    }

    /// `Cannot index <container> with string "<key>"`, or, for a non-string
    /// key, `Cannot index <container> with <key type>`.
    ///
    /// jq embeds the key's text only when it is a string, and does not
    /// truncate it (except at a NUL byte, #7450), but leaves it out of a key of
    /// 30 bytes or more (#5817). A slice reports its key as `object`, because jq models
    /// `.[a:b]` as indexing with `{"start":a,"end":b}`.
    pub fn cannot_index(container_type: &str, key: &OwnedValue) -> Self {
        if let Some(err) = Self::unreadable_container(container_type) {
            return err;
        }
        match key {
            OwnedValue::String(k) => Self::cannot_index_with_field(container_type, k),
            other => Self::cannot_index_with_type(container_type, other.type_name()),
        }
    }

    /// `Cannot index <container> with <key type>`, for call sites that know
    /// the key's kind but do not have the value to hand.
    pub fn cannot_index_with_type(container_type: &str, key_type: &str) -> Self {
        if let Some(err) = Self::unreadable_container(container_type) {
            return err;
        }
        Self::new(format!("Cannot index {container_type} with {key_type}"))
    }

    /// `Cannot index <container> with string "<key>"`, for the common case of
    /// a field access whose key is already a `&str`.
    pub fn cannot_index_with_field(container_type: &str, key: &str) -> Self {
        if let Some(err) = Self::unreadable_container(container_type) {
            return err;
        }
        // jq words a key of `LONG_INDEX_KEY` bytes or more without its text (#5817).
        if key.len() >= LONG_INDEX_KEY {
            return Self::new(format!("Cannot index {container_type} with string"));
        }
        // jq writes the key with a C `%s`, which stops at a NUL byte (#7450): jq 1.7.1 answers
        // `Cannot index array with string "a"` for the key `"a\u0000b"`, the closing quote and
        // the rest of the message kept. The length test above reads the whole key.
        let shown = key.split('\0').next().unwrap_or(key);
        Self::new(format!(
            "Cannot index {container_type} with string \"{shown}\""
        ))
    }

    /// `Cannot use <type> (<v>) as object key`.
    ///
    /// jq builds an object key from an arbitrary expression and refuses a
    /// non-string one where it would be inserted, so `{(0):1}` and
    /// `[{"key":0}] | from_entries` report the same sentence — jq *defines*
    /// `from_entries` as `map({(.key // .Key // .name // .Name): …})`, so the
    /// two are one raise site in jq and one constructor here (#391).
    pub fn cannot_use_as_object_key(key: &OwnedValue) -> Self {
        Self::new(format!("Cannot use {} as object key", describe(key)))
    }

    /// `invalid UTF-8 in comment`.
    ///
    /// Raised by the `line_comment` builtin (issue #797) when a node's
    /// trailing comment bytes aren't valid UTF-8. Mirrors
    /// `YamlValue::Error("invalid UTF-8 in anchor name")`'s handling of the
    /// identical situation for anchor names, so "invalid" surfaces as an
    /// error here too, rather than silently reading back as "no comment".
    pub fn invalid_utf8_in_comment() -> Self {
        Self::new("invalid UTF-8 in comment")
    }

    /// `Path must be specified as an array`.
    ///
    /// Raised by the path builtins when their path argument is not an array at
    /// all — `1 | setpath("a"; 1)`.
    pub fn path_must_be_array() -> Self {
        Self::new("Path must be specified as an array")
    }

    /// `Paths must be specified as an array`.
    ///
    /// `delpaths`'s own whole-argument shape refusal — `delpaths(1)`,
    /// `delpaths(null)`. Spelled with the plural noun, distinct from
    /// [`Self::path_must_be_array`], which is `setpath`/`getpath`'s sentence
    /// for the same shape of mistake.
    pub fn paths_must_be_array() -> Self {
        Self::new("Paths must be specified as an array")
    }

    /// `expected a single result but found <n>`.
    ///
    /// yq mode's refusal of a multi-output `delpaths` argument (#1279), and
    /// of any `fanout_arg` gate that is not `setpath`. Real yq refuses these
    /// too, unlike its `has`/`test`/`sub`, which quietly take the argument's
    /// first output. succinctly's wording here is its own; `setpath` has the
    /// per-slot spellings yq uses ([`Self::setpath_expects_single_path`] and
    /// [`Self::setpath_expects_single_value`], #1380). What matters is that
    /// yq mode keeps *erroring* rather than starting to fan out or silently
    /// truncate.
    pub fn single_argument_result_required(found: usize) -> Self {
        Self::new(format!("expected a single result but found {found}"))
    }

    /// `Path must be specified as array, not <type>`.
    ///
    /// `delpaths(paths)` raises this for one entry of `paths` that is not
    /// itself an array — `delpaths([0])`, `delpaths(["a"])`. Checked over the
    /// whole list before any deletion runs, so a bad entry anywhere refuses
    /// the call rather than deleting the entries that sort ahead of it.
    pub fn path_must_be_array_not(type_name: &str) -> Self {
        Self::new(format!("Path must be specified as array, not {type_name}"))
    }

    /// `DELPATHS: expected either a !!str or !!int in the path, found <tag> instead`.
    ///
    /// yq-mode-only. Real yq's `delpaths()` accepts only `!!str`/`!!int`
    /// path components — every other YAML type errors here, `tag` naming
    /// whichever one was actually found. Originally #1162 (a slice-
    /// descriptor path component, `{"start":s,"end":e}`, `path(.[a:b])`'s
    /// own output shape — unlike real jq, which accepts one at any position
    /// and splices through the named sub-range) scoped this to just
    /// `!!map`; #1220 found the real rule is this much broader one —
    /// `!!null`/`!!bool`/`!!float`/`!!seq` all hit the identical message,
    /// substituting their own tag. Verified live against yq v4.53.3 for
    /// every variant, at both a top-level and a nested position, including
    /// that a plain `!!int` is accepted but a whole-number-valued `!!float`
    /// (`1.0`) is not.
    pub fn delpaths_rejects_type(tag: &str) -> Self {
        Self::new(format!(
            "DELPATHS: expected either a !!str or !!int in the path, found {tag} instead"
        ))
    }

    /// `delpaths` met a path that ends where a longer path sorted before it, in the same run,
    /// continues past (#8385). jq 1.7.1 aborts here, on the assertion that every path of a run is
    /// longer than the depth it is grouped at (`delpaths_sorted`, `jv_aux.c`, exit 134): its run
    /// test (`jv_equal`) finds one container holding a NaN equal to itself, while its sort puts the
    /// NaN below itself and so can put the longer path first (`[nan] as $v | [] |
    /// delpaths([[[$v],$v],[[$v]]])`). succinctly raises this catchable error instead, since
    /// matching would take the process down (ADR-0018).
    pub fn delpaths_path_ends_inside_its_run() -> Self {
        Self::new(
            "delpaths: a path ends at a key that a longer path sorted before it continues past",
        )
    }

    /// `SETPATH: expected either a !!str or !!int in the path, found <tag> instead`.
    ///
    /// yq-mode-only, `setpath`'s twin of [`Self::delpaths_rejects_type`] (#1380). Real yq
    /// checks every element of the path before it reads the value argument or navigates, and
    /// accepts only `!!str` and `!!int`: a slice descriptor (`!!map`), `!!seq`, `!!bool`,
    /// `!!null` and any `!!float` (`1.5`, and `1.0` too) hit this one message with their own
    /// tag. Verified live against yq v4.53.3.
    pub fn setpath_rejects_type(tag: &str) -> Self {
        Self::new(format!(
            "SETPATH: expected either a !!str or !!int in the path, found {tag} instead"
        ))
    }

    /// `SETPATH: expected single path but found <n> results instead`.
    ///
    /// yq mode's refusal of a multi-output `setpath` path argument (#1380); the value slot's
    /// twin is [`Self::setpath_expects_single_value`].
    pub fn setpath_expects_single_path(found: usize) -> Self {
        Self::new(format!(
            "SETPATH: expected single path but found {found} results instead"
        ))
    }

    /// `SETPATH: expected single value on RHS but found <n>`.
    pub fn setpath_expects_single_value(found: usize) -> Self {
        Self::new(format!(
            "SETPATH: expected single value on RHS but found {found}"
        ))
    }

    /// `SETPATH: expected path array, but got <tag> instead`.
    pub fn setpath_expects_path_array(tag: &str) -> Self {
        Self::new(format!(
            "SETPATH: expected path array, but got {tag} instead"
        ))
    }

    /// `Cannot delete fields from <type>`.
    ///
    /// `delpaths`/`del` reached a scalar (other than `null`) as the container
    /// to delete a key from — `1 | delpaths([[0]])`.
    pub fn cannot_delete_fields_from(type_name: &str) -> Self {
        Self::new(format!("Cannot delete fields from {type_name}"))
    }

    /// `Cannot delete <type> field of object`.
    ///
    /// `delpaths`/`del` named an object field to delete with a non-string key
    /// — `{"a":1} | delpaths([[0]])`.
    pub fn cannot_delete_field_of_object(key_type: &str) -> Self {
        Self::new(format!("Cannot delete {key_type} field of object"))
    }

    /// `Cannot delete <type> element of array`.
    ///
    /// `delpaths`/`del` named an array element to delete with a non-number
    /// key — `[1,2] | delpaths([["a"]])`.
    pub fn cannot_delete_element_of_array(key_type: &str) -> Self {
        Self::new(format!("Cannot delete {key_type} element of array"))
    }

    /// `Out of bounds negative array index`.
    ///
    /// jq raises this for a negative index that is still negative after being
    /// resolved against the array's length — `[1,2] | setpath([-5]; 9)`. The
    /// sentence carries neither the index nor the length.
    pub fn out_of_bounds_negative_index() -> Self {
        Self::new(Self::OUT_OF_BOUNDS_NEGATIVE_INDEX)
    }

    /// `Cannot update field at array index of array`.
    ///
    /// A write through an array-valued path component: jq's `setpath` finds
    /// the subarray-search key where it wanted an index, so `[1,2] | .[[1]] =
    /// 5`, `|= 5` and `setpath([[1]]; 5)` all stop here (#3506). A
    /// write-time application error, so an inline `?` does not hide it.
    pub fn cannot_update_field_at_array_index_of_array() -> Self {
        Self::new(Self::CANNOT_UPDATE_ARRAY_INDEX_OF_ARRAY)
    }

    /// `Cannot set array element at NaN index`.
    ///
    /// jq's `jv_array_set` refuses a NaN index when a write reaches it; the
    /// path naming it is fine (`path(.[nan])` is `[null]`), so this is raised
    /// by the write, not by resolving the path (#5245). An inline `?` does not
    /// hide it: that covers reaching the target, not writing there.
    pub fn nan_index() -> Self {
        Self::new(Self::NAN_INDEX)
    }

    const CANNOT_UPDATE_ARRAY_INDEX_OF_ARRAY: &'static str =
        "Cannot update field at array index of array";
    const NAN_INDEX: &'static str = "Cannot set array element at NaN index";
    const OUT_OF_BOUNDS_NEGATIVE_INDEX: &'static str = "Out of bounds negative array index";
    const SLICE_ASSIGN_NON_ARRAY: &'static str =
        "A slice of an array can only be assigned another array";
    const CANNOT_UPDATE_STRING_SLICES: &'static str = "Cannot update string slices";

    /// Whether this is one of the write-time *application* checks jq's `?`
    /// does not suppress, unlike every other indexing error it raises (`?`
    /// only suppresses a failure to *reach* a target while collecting a
    /// path; once a write is confirmed to land somewhere, a mismatch in what
    /// gets written there survives even an inline `?`). Four messages
    /// qualify, each confirmed live against jq 1.7.1: [`Self::out_of_bounds_negative_index`]
    /// (`.a[-5]? = 9` still raises), [`Self::slice_assign_non_array`]
    /// (`.a[0:1]? = 9`, a non-array RHS, still raises), and
    /// [`Self::cannot_update_string_slices`] (`"str"[0:1]? = "x"` still
    /// raises) — #498, #1303 — and [`Self::cannot_update_field_at_array_index_of_array`]
    /// (`.[[1]]? = 5`, #3506).
    ///
    /// Contrast a genuinely *non-sliceable* target (`true[0:1]? = 9`) — that
    /// one **is** suppressed, since it's a navigation failure (the slice
    /// never applies to a boolean at all), not a write-time application one;
    /// `through_slice`'s own `_ if optional => Ok(())` arm already handles
    /// that case correctly and is unaffected by this predicate.
    ///
    /// The lone call site that needs to tell these apart from an ordinary
    /// (suppressible) navigation failure is `set_path`'s `Expr::Optional`
    /// arm in `eval.rs`.
    pub fn is_write_time_application_error(&self) -> bool {
        // yq words the same refusal after the index as written (#2335); it is just as
        // unsuppressible, so it is named here rather than left to the read side raising first.
        self.is_yq_negative_index_error()
            || self.message == Self::OUT_OF_BOUNDS_NEGATIVE_INDEX
            || self.message == Self::SLICE_ASSIGN_NON_ARRAY
            || self.message == Self::CANNOT_UPDATE_STRING_SLICES
            || self.message == Self::CANNOT_UPDATE_ARRAY_INDEX_OF_ARRAY
    }

    /// `Array/string slice indices must be integers`.
    ///
    /// The slice path component `{"start":s,"end":e}` was malformed. jq wants
    /// *both* keys present — an explicit `null` counts, a missing one does not
    /// — and each holding a number or `null`, so `[1,2] | setpath([{"foo":1}];
    /// 9)` and `[1,2,3] | delpaths([[{}]])` both land here. Extra keys are
    /// ignored.
    pub fn slice_indices_not_integers() -> Self {
        Self::new("Array/string slice indices must be integers")
    }

    /// `expected to find 1 number, got N instead`: a yq slice bound that did
    /// not produce exactly one value (#4197 for none, #2056 for several).
    ///
    /// Real yq evaluates each bound of `.[S:T]` in full and wants exactly one
    /// number from it, wherever the slice is read or written and whatever the
    /// target is (`null` and scalars included), and neither `?` nor `//`
    /// suppresses it: `.b[select(false):]`, `.b[$typo:]`, `.b[1:select(false)] = 9`,
    /// `del(.b[select(false):])` and `.b[(0,1):2]` all raise it (yq v4.53.3), the
    /// count check coming before the value is parsed. jq's generator model reads
    /// an empty bound as "no slice" and a several-valued one as a fan-out, which
    /// is jq mode's rule; this is only raised in yq mode.
    pub fn slice_bound_count(count: usize) -> Self {
        Self::new(format!("expected to find 1 number, got {count} instead"))
    }

    /// `A slice of an array can only be assigned another array`.
    ///
    /// Writing through a slice splices the replacement in element by element,
    /// so it has to be an array: `[1,2,3] | .[1:2] = "x"`. Raised on whatever
    /// reaches the slice, which for a deeper path is the *result* of the rest
    /// of the walk — `null | setpath([{"start":0,"end":1},"a"]; 9)` builds
    /// `{"a":9}` and refuses it here.
    pub fn slice_assign_non_array() -> Self {
        Self::new(Self::SLICE_ASSIGN_NON_ARRAY)
    }

    /// `Cannot update string slices`.
    ///
    /// jq reads a string slice but will not write one back, whatever the
    /// replacement: `"abcdef" | .[1:2] = "x"`, `|= "x"`, and the `setpath`
    /// spelling all report this.
    pub fn cannot_update_string_slices() -> Self {
        Self::new(Self::CANNOT_UPDATE_STRING_SLICES)
    }

    /// `Cannot iterate over <type> (<value>)`.
    ///
    /// The jq-pinned shim this once forwarded from (#1055) is gone: #1494
    /// finished migrating every production call site to pass its own real
    /// `S::TAG` instead of a hardcoded `EvalTag::Jq`.
    ///
    /// jq-mode only, despite taking a `tag` parameter for the value-preview
    /// convention (#1494/#1900): #1901 found real yq doesn't use this
    /// template at all for `any`/`all`/`flatten`/`group_by`/`unique`/
    /// `unique_by`/`from_entries` -- see [`Self::yq_only_supports_arrays`],
    /// [`Self::yq_only_arrays_supported_for`], and
    /// [`Self::yq_from_entries_requires_array`] for real yq's own wording,
    /// confirmed live against v4.53.3.
    pub fn cannot_iterate_with(tag: EvalTag, value: &OwnedValue) -> Self {
        Self::new(format!("Cannot iterate over {}", describe_with(tag, value)))
    }

    /// `<builtin> only supports arrays, was <tag>` (#1901).
    ///
    /// Real yq's own wording for `any`/`all` on a non-array (object or
    /// scalar) -- confirmed live against yq v4.53.3: `5 | any` is `"any only
    /// supports arrays, was !!int"`, `{"a":1} | any` is `"any only supports
    /// arrays, was !!map"`. Unlike jq (whose `any`/`all` iterate an object's
    /// *values*), real yq rejects an object the same as a scalar -- so this
    /// covers both, not just the scalar case `cannot_iterate_with` was
    /// reached for.
    pub fn yq_only_supports_arrays(builtin: &str, tag: &str) -> Self {
        Self::new(format!("{builtin} only supports arrays, was {tag}"))
    }

    /// `only arrays are supported for <op>` (#1901).
    ///
    /// Real yq's own wording for `flatten`/`group_by`/`unique`/`unique_by`
    /// on a non-array -- confirmed live against yq v4.53.3: `5 | flatten` is
    /// `"only arrays are supported for flatten"`, `5 | group_by(.)` is
    /// `"...for group by"`, and both `5 | unique` and `5 | unique_by(.)` are
    /// `"...for unique"` (`unique_by` does **not** get its own `"unique
    /// by"` wording -- confirmed live, not a typo here). No YAML tag in this
    /// one, unlike [`Self::yq_only_supports_arrays`] -- real yq's own
    /// message doesn't name the offending type for these four.
    pub fn yq_only_arrays_supported_for(op: &str) -> Self {
        Self::new(format!("only arrays are supported for {op}"))
    }

    /// `from entries only runs against arrays` (#1901).
    ///
    /// Real yq's own wording for `from_entries` on a non-array -- confirmed
    /// live against yq v4.53.3, for both an object and a scalar input.
    pub fn yq_from_entries_requires_array() -> Self {
        Self::new("from entries only runs against arrays")
    }

    /// `expected to find one 'key' entry but found 0 in position 3` (#4399).
    ///
    /// Real yq's `from_entries` traverses exactly a `key` and a `value` child of each entry
    /// and refuses an entry that lacks one, naming the entry's position in the array.
    pub fn yq_entry_field_missing(field: &str, found: usize, position: usize) -> Self {
        Self::new(format!(
            "expected to find one '{field}' entry but found {found} in position {position}"
        ))
    }

    /// `index [N] out of range, array size is M` (#2254).
    ///
    /// Real yq's own wording for a negative array index whose magnitude
    /// still exceeds the array length after resolving against it -- unlike
    /// jq, which treats this the same as a positive out-of-range index
    /// (`null`, not an error). Confirmed live against yq v4.53.3:
    /// `[1,2] | .[-3]` raises this, `[1,2] | .[-1]`/`.[-2]` (in-bounds
    /// wraparound) don't, and `[1,2] | .[5]` (positive OOB) is `null`, not
    /// an error -- the asymmetry is specific to the negative-magnitude
    /// case. `N` here is the original, unresolved index (`-3`, not the
    /// still-negative sum) -- real yq's own message reports the argument as
    /// written, not the arithmetic.
    ///
    /// Not suppressed by `optional` -- confirmed live that real yq's own
    /// lexer *does* accept `?` after a bare bracket index (`.a[-5]?` parses
    /// fine; only the *parenthesized* form, `(.a[-5])?`, is rejected, a
    /// different construct), and the error still raises through it
    /// (`.a[-5]?` on `[1,2]` still exits 1 with this same message in real
    /// yq). An earlier version of this comment claimed no oracle existed
    /// for either direction, based on testing only the parenthesized form
    /// — see [`Self::is_yq_negative_index_error`], consulted by every
    /// `?`/`try` dispatch point on the read side, for how this is kept
    /// unsuppressible.
    pub fn yq_negative_index_out_of_range(index: i64, len: usize) -> Self {
        Self::new(format!("index [{index}] out of range, array size is {len}"))
    }

    /// Whether this is a [`Self::yq_negative_index_out_of_range`] -- `?`
    /// does not suppress it, the same way [`Self::is_write_time_application_error`]
    /// and [`Self::is_decode_failure`] each carve out their own
    /// never-suppressed category. Matched on message text like
    /// [`Self::is_write_time_application_error`]'s own pair, rather than
    /// adding a fourth [`ErrorKind`] variant purely for one message.
    pub fn is_yq_negative_index_error(&self) -> bool {
        self.message.starts_with("index [")
            && self.message.contains("] out of range, array size is ")
    }

    /// `strptime/1 requires string inputs and arguments` (#929).
    ///
    /// jq's C implementation validates `strptime`'s input *and* format
    /// argument with a single combined check, raising this exact message
    /// regardless of which one is the non-string offender — confirmed live
    /// against jq 1.7.1 for all three: a non-string format on a valid
    /// string input, a non-string input with a valid format string, and
    /// `fromdate`/`fromdateiso8601` (defined in terms of `strptime`) on a
    /// non-string input. (A non-string format *and* non-string input
    /// together crashes real jq with a C assertion failure rather than
    /// raising this message — not reproduced here; this message is
    /// strictly better than a crash for that combination.)
    pub fn strptime_requires_string() -> Self {
        Self::new("strptime/1 requires string inputs and arguments")
    }

    /// `<name> is not a valid format` for a string, `<type> (<value>) is not
    /// a valid format` for anything else (#3046) -- `format(name)`'s refusal,
    /// both wordings captured from jq 1.7.1 (`"x" | format("nope")`,
    /// `"x" | format(1)`).
    pub fn not_a_valid_format(name: &OwnedValue) -> Self {
        match name {
            OwnedValue::String(s) => Self::new(format!("{s} is not a valid format")),
            other => Self::new(format!("{} is not a valid format", describe(other))),
        }
    }

    /// `<type> (<value>) cannot be <format>-formatted, only array` (#929).
    ///
    /// Raised by `@csv`/`@tsv` for a non-array top-level value — confirmed
    /// live against jq 1.7.1: `5 | @csv` is `"number (5) cannot be
    /// csv-formatted, only array"`, `5 | @tsv` the same with `tsv`.
    pub fn cannot_be_dsv_formatted(value: &OwnedValue, format: &str) -> Self {
        Self::new(format!(
            "{} cannot be {format}-formatted, only array",
            describe(value)
        ))
    }

    /// `<type> (<value>) can not be escaped for shell` (#929).
    ///
    /// Raised by `@sh` for a value that isn't a string, number, boolean,
    /// `null`, or array of those (jq's own shell-quoting rules) — confirmed
    /// live against jq 1.7.1: `{"a":1} | @sh` is `"object ({\"a\":1}) can
    /// not be escaped for shell"`.
    pub fn cannot_be_shell_escaped(value: &OwnedValue) -> Self {
        Self::new(format!("{} can not be escaped for shell", describe(value)))
    }

    /// `<type> (<value>) is not valid in a csv row` (#991).
    ///
    /// Raised by `@csv`/`@tsv`/`@dsv` for a row containing a nested array or
    /// object element, instead of silently stringifying it -- confirmed live
    /// against jq 1.7.1: `[[1,2]] | @csv` is `"array ([1,2]) is not valid in
    /// a csv row"`. `@tsv` reports the identical "csv row" wording rather
    /// than "tsv row" -- a real jq wording quirk (also confirmed live), not
    /// a succinctly bug reproduced here.
    pub fn not_valid_in_csv_row(value: &OwnedValue) -> Self {
        Self::new(format!("{} is not valid in a csv row", describe(value)))
    }

    /// `<type> (<value>) trailing base64 byte found` (#1120).
    ///
    /// Raised by `@base64d` when, after truncating at the first `=`
    /// (real jq discards it and everything after, not just within its own
    /// 4-character group), the remaining data's length has exactly a
    /// 1-character remainder past a multiple of 4 -- one base64 character
    /// (6 bits) can't carry even a single byte (8 bits). Confirmed live
    /// against jq 1.7.1: `"false" | @base64d` is `"string (\"false\")
    /// trailing base64 byte found"`.
    pub fn base64_trailing_byte(value: &OwnedValue) -> Self {
        Self::new(format!("{} trailing base64 byte found", describe(value)))
    }

    /// `<type> (<value>) is not valid base64 data` (#1146).
    ///
    /// Raised by `@base64d` (jq mode) when a byte in the input isn't a
    /// member of the base64 alphabet. Confirmed live against jq 1.7.1:
    /// `"ab!d" | @base64d` is `"string (\"ab!d\") is not valid base64
    /// data"`. Distinct from [`Self::base64_trailing_byte`] above, which
    /// covers a *different* jq wording for a too-short trailing group of
    /// otherwise-valid characters -- this one is for an outright invalid
    /// byte anywhere in the input.
    pub fn base64_invalid_data(value: &OwnedValue) -> Self {
        Self::new(format!("{} is not valid base64 data", describe(value)))
    }

    /// yq's `@base64d` refusal (#1146, #6997): Go's base64 decoder's own message,
    /// `illegal base64 data at input byte N` or `unexpected EOF` (see
    /// [`super::go_base64::GoBase64Error`] for what `N` counts). Unlike jq's two-message split
    /// ([`Self::base64_invalid_data`]/[`Self::base64_trailing_byte`]), it names no value.
    pub fn go_base64(error: super::go_base64::GoBase64Error) -> Self {
        Self::new(format!("{error}"))
    }

    /// `invalid URL escape "<escape>"` (#1138).
    ///
    /// Raised by yq mode's `@urid` when a `%` isn't immediately followed by two
    /// valid hex digits. jq mode raises jq 1.8.2's own wording instead
    /// ([`Self::urid_not_a_valid_uri_encoding`], #6726): while `@urid` had no jq oracle this
    /// fired identically in both modes, and `format_urid` now branches on `S::TAG` for it.
    ///
    /// `raw` is `%` plus whatever 0, 1, or 2 bytes actually follow it in
    /// the input (not validated -- confirmed live against yq v4.53.3 that
    /// both bytes are echoed verbatim even when only one, or neither, is
    /// a valid hex digit, and that a literal `%` immediately after the
    /// first one is included unchanged rather than treated as a new
    /// escape's start: `"x%y%zz" | @urid` -> `invalid URL escape "%y%"`,
    /// not `"%y"`). Takes raw bytes, not a `&str` (#1216): a `%` this
    /// close to the end of the input can truncate a multi-byte UTF-8
    /// character mid-sequence, which no `&str` can represent at all.
    /// `quote_bytes_go_style` (this module's own private helper) handles
    /// both a complete, valid character
    /// (Rust's own `Debug` escaping, confirmed live to match real yq's
    /// Go-style quoting for embedded `"`/`\`/control characters exactly:
    /// `%"y` -> `%\"y`, `%\y` -> `%\\y`, a literal tab -> `%\ty`) and a
    /// truncated one (raw `\xHH` per byte, matching real yq's own
    /// Go-`%q`-style escaping there too -- previously a documented,
    /// deliberate divergence, this is what #1216 closes).
    pub fn urid_invalid_escape(raw: &[u8]) -> Self {
        Self::new(format!("invalid URL escape {}", quote_bytes_go_style(raw)))
    }

    /// `string (<value>) is not a valid uri encoding` (#6726).
    ///
    /// Raised by `@urid` in jq mode, as jq 1.8.2 raises it, for a `%` that is not followed by two hex
    /// digits and for escapes that decode to bytes that are not valid UTF-8. `text` is the
    /// stringified input, which jq names whole (the message is always `string (...)`, whatever the
    /// input was before `tostring`). jq 1.8.2 truncates the dump of a value in this message to 29
    /// bytes: a longer one keeps its first 25 bytes (cut back to a character boundary, never to a
    /// U+FFFD), then `...`, then the dump's own last byte, here the closing quote
    /// (`string ("%aaaaaaaaaaaaaaaaaaaaaaa...")`); the 1.7.1 messages cut a 15-byte buffer and drop the
    /// closing byte, which is what the other messages here write (`describe`).
    pub fn urid_not_a_valid_uri_encoding(text: &str) -> Self {
        let mut sink = PreviewSink::new(URID_DUMP_BUDGET);
        let _ = stream_owned_value_json_jq(&OwnedValue::String(text.into()), &mut sink);
        let dump = if sink.overflowed {
            sink.truncate_to(URID_DUMP_KEEP);
            sink.buf.push_str("...\"");
            sink.buf
        } else {
            sink.buf
        };
        Self::new(format!("string ({dump}) is not a valid uri encoding"))
    }

    /// `Invalid path expression with result <value>` (#530).
    ///
    /// Raised by `path()` when the filter it was given is not a path
    /// expression at all — `path(1)`, `path(length)`, `path({a:1})` — rather
    /// than one jq recognises but leaves unresolved. Unlike the `describe`-
    /// shaped messages above, jq embeds the bare dump here, not
    /// `<type> (<dump>)`: `path(1)` reports `result 1`, not
    /// `result number (1)`. #2179: this message's dump does *not* share
    /// `DUMP_KEEP`/`DUMP_BUDGET` with the `describe`-shaped ones -- jq's own
    /// `PATH_END` case uses a wider `char errbuf[30]`, not the `errbuf[15]`
    /// those use, giving `DUMP_KEEP_WIDE` (26 bytes) here instead (see that
    /// constant's own doc comment).
    pub fn invalid_path_expression(value: &OwnedValue) -> Self {
        Self::with_kind(
            format!(
                "{}{}",
                Self::INVALID_PATH_EXPRESSION_PREFIX,
                dump_truncated_wide(value)
            ),
            ErrorKind::InvalidPathExpression,
        )
    }

    const INVALID_PATH_EXPRESSION_PREFIX: &'static str = "Invalid path expression with result ";

    /// [`Self::invalid_path_expression`], raised as the path resolver's
    /// *guess* (#3579, #3267): the same message, so the user still reads jq's
    /// own wording, but [`ErrorKind::GuessedPathRefusal`], which no `?`,
    /// `try` or `catch` suppresses, in path or value position.
    ///
    /// [`Self::into_guessed_path_refusal`] cannot do this for the terminal
    /// "with result" refusal: it reclassifies only the "near attempt to ..."
    /// family ([`Self::is_untracked_navigation_error`]) and returns anything
    /// else unchanged.
    pub(crate) fn invalid_path_expression_guessed(value: &OwnedValue) -> Self {
        Self::with_kind(
            Self::invalid_path_expression(value).message,
            ErrorKind::GuessedPathRefusal,
        )
    }

    /// This [`Self::is_untracked_navigation_error`] refusal, reclassified as
    /// the path resolver's *guess* (#3267): same message, so the user still
    /// reads jq's own wording, but [`ErrorKind::GuessedPathRefusal`], which
    /// no `?`, `try` or `catch` suppresses, in path or value position.
    ///
    /// For a refusal the path resolver raised only because it could not
    /// prove where jq's register was: jq may well have answered there, so
    /// catching it would turn a divergence into a silently lost write --
    /// `del(. as $x | has("a") | try ($x | .a))` echoing the document where
    /// jq deletes `.a`, or `[del(...)?]` dropping the output altogether.
    /// Uncaught, it is a loud refusal instead: ADR-0018's rule 4. Any other
    /// error is returned unchanged -- including the terminal "with result"
    /// refusal, which a resolver guess of that kind raises guessed directly
    /// through [`Self::invalid_path_expression_guessed`] (#3579).
    pub(crate) fn into_guessed_path_refusal(self) -> Self {
        if self.is_untracked_navigation_error() {
            Self::with_kind(self.message, ErrorKind::GuessedPathRefusal)
        } else {
            self
        }
    }

    /// Whether this is the path resolver's *guessed* refusal (#3267): it
    /// refused a value jq could still have been
    /// holding as its path register, having lost track of that register.
    /// Always uncatchable -- unlike [`Self::is_invalid_path_expression`],
    /// in value position too, because jq itself may not have raised at all.
    pub fn is_guessed_path_refusal(&self) -> bool {
        matches!(
            self.value,
            EvalErrorPayload::Kind(ErrorKind::GuessedPathRefusal)
        )
    }

    /// Construct an uncatchable [`ErrorKind::GuessedPathRefusal`] error (#9645).
    #[cfg(any(feature = "std", test))]
    pub(crate) fn guessed_path_refusal(msg: impl Into<String>) -> Self {
        Self::with_kind(msg, ErrorKind::GuessedPathRefusal)
    }

    /// The signal `|=`'s update filter raises when a `?//` retry past its
    /// first output yields nothing (#3663): jq's `_modify` `reduce` then ends
    /// with no state, so its whole accumulator is `null` from that path on.
    /// Never reaches the user -- `eval_update_impl` catches it at each path.
    pub(crate) fn update_collapse() -> Self {
        Self::with_kind("update collapsed", ErrorKind::UpdateCollapse)
    }

    /// An `-o=<format>` encoder refusing a result (#6923), tagged so the yq runner keeps the
    /// results printed before it: yq runs its encoders while it prints each result, where an error
    /// raised by the program itself prints nothing.
    pub(crate) fn output_encoder(message: impl Into<String>) -> Self {
        Self::with_kind(message, ErrorKind::OutputEncoder)
    }

    /// Whether this is an `-o=<format>` encoder's refusal (#6923).
    pub fn is_output_encoder(&self) -> bool {
        matches!(self.value, EvalErrorPayload::Kind(ErrorKind::OutputEncoder))
    }

    /// Whether this is the internal update-collapse signal (#3663).
    pub fn is_update_collapse(&self) -> bool {
        matches!(
            self.value,
            EvalErrorPayload::Kind(ErrorKind::UpdateCollapse)
        )
    }

    /// `Invalid path expression near attempt to access element <k> of <v>`
    /// (#843).
    ///
    /// Raised by `path()` when a genuine navigation step (a field, a
    /// literal/computed index, or a slice) is attempted against a value that
    /// was not itself reached by real navigation from the expression's
    /// original input — today, only the payload `catch` binds to `.` inside
    /// its handler (`resolve_catch` in `eval.rs`). Unlike
    /// [`Self::invalid_path_expression`] above (`?`/`try` never suppress
    /// it), this is mostly an *ordinary*, catchable error — confirmed live
    /// against jq 1.7.1: `path(try (.a, error({b:1})) catch (.b)?)` prints
    /// only `["a"]`, no error, and a *nested*
    /// `try (.a, error({b:1})) catch (try .b catch "caught")` actually runs
    /// `"caught"`. The one exception is a *bare* postfix `?` directly on the
    /// plain field/index/iterate/slice access that raised it (`.b?`, not
    /// `(.b)?`) — jq does not suppress it there either (confirmed live:
    /// `path(try (.a, error(5)) catch .b?)` still raises), which is what
    /// [`Self::is_untracked_navigation_error`] exists for. So this
    /// constructor deliberately does *not* participate in
    /// [`Self::is_invalid_path_expression`] — only in that narrower,
    /// position-sensitive check.
    ///
    /// #2179: `element`/`container` are truncated at *different* widths, not
    /// the same one -- jq's own `INDEX`/`INDEX_OPT` case truncates the key
    /// (`element`) with `char keybuf[15]` (the narrow, shared `DUMP_KEEP`,
    /// unchanged) but the container with its own `char objbuf[30]`
    /// (`DUMP_KEEP_WIDE`, the same wide constant [`Self::invalid_path_expression`]
    /// uses), confirmed against jq 1.7.1's C source and live-verified.
    pub fn invalid_path_expression_near_access(
        element: &OwnedValue,
        container: &OwnedValue,
    ) -> Self {
        Self::with_kind(
            format!(
                "{}{} of {}",
                Self::UNTRACKED_NAVIGATION_ACCESS_PREFIX,
                dump_truncated(element),
                dump_truncated_wide(container)
            ),
            ErrorKind::UntrackedNavigation,
        )
    }

    const UNTRACKED_NAVIGATION_ACCESS_PREFIX: &'static str =
        "Invalid path expression near attempt to access element ";

    /// `Invalid path expression near attempt to iterate through <v>` (#843).
    ///
    /// The `.[]`/`Expr::Iterate` sibling of
    /// [`Self::invalid_path_expression_near_access`] — same trigger (a
    /// genuine navigation attempt against an untracked value), same
    /// mostly-catchable status (see that constructor's doc comment for the
    /// bare-`?` exception both share), just jq's distinct wording for
    /// iteration rather than a keyed access (confirmed live:
    /// `path(try (.a, error(5)) catch .[])` on a caught scalar `5` reports
    /// "near attempt to iterate through 5", never "Cannot iterate over
    /// number").
    ///
    /// #2179: `container` uses the same wide truncation as
    /// [`Self::invalid_path_expression_near_access`]'s own container -- jq's
    /// `EACH`/`EACH_OPT` case truncates with `char errbuf[30]`, confirmed
    /// against jq 1.7.1's C source and live-verified.
    pub fn invalid_path_expression_near_iterate(container: &OwnedValue) -> Self {
        Self::with_kind(
            format!(
                "{}{}",
                Self::UNTRACKED_NAVIGATION_ITERATE_PREFIX,
                dump_truncated_wide(container)
            ),
            ErrorKind::UntrackedNavigation,
        )
    }

    const UNTRACKED_NAVIGATION_ITERATE_PREFIX: &'static str =
        "Invalid path expression near attempt to iterate through ";

    /// Whether this is one of [`Self::invalid_path_expression_near_access`]/
    /// [`Self::invalid_path_expression_near_iterate`] (#843) — an untracked
    /// navigation attempt inside a `catch` handler. Unlike
    /// [`Self::is_invalid_path_expression`], this error *is* ordinarily
    /// suppressed by `?`/bare `try` — except in one narrow position, a bare
    /// postfix `?` directly wrapping the plain `Field`/`Index`/`Iterate`/
    /// `Slice` access that raised it, which is exactly why this needs its
    /// own predicate rather than reusing `is_invalid_path_expression`'s
    /// blanket "never suppressed" rule: `resolve_node`'s `Expr::Optional`
    /// arm consults this, but only for that one bare-primitive shape, to
    /// decide *not* to prune it there — see that arm's doc comment for the
    /// jq-1.7.1-confirmed `.b?` vs `(.b)?` distinction this exists for.
    pub fn is_untracked_navigation_error(&self) -> bool {
        matches!(
            self.value,
            EvalErrorPayload::Kind(ErrorKind::UntrackedNavigation)
        )
    }

    /// Whether this is an [`Self::invalid_path_expression`] — a statement
    /// that the *filter* is not a path expression, not a runtime value
    /// error. `?` only suppresses failures raised while collecting a path
    /// (a missing key, an out-of-range index, ...); this survives it, the
    /// same way [`Self::is_write_time_application_error`] does for the write
    /// side (#530: confirmed live — `path(("a")?)` still raises in jq). The
    /// lone call site that needs to tell the two apart is `resolve_node`'s
    /// bare-`?` arm in `eval.rs`.
    pub fn is_invalid_path_expression(&self) -> bool {
        matches!(
            self.value,
            EvalErrorPayload::Kind(ErrorKind::InvalidPathExpression)
        )
    }

    /// A decode failure while materializing a lazily-indexed document value
    /// (#1247): invalid UTF-8, an unrecoverable escape, a malformed number
    /// literal, or (#2286) a document the semi-index accepted structurally
    /// but that a strict re-validation then found isn't actually valid
    /// JSON (`EvalError::malformed_json_text` and its
    /// `malformed_member_error`/`malformed_delimiter_error`/
    /// `malformed_element_error` callers). Unlike an ordinary
    /// type-mismatch error, this must never be suppressed by `?` or caught
    /// by `try`/`catch` (#1620) — jq's own equivalent is a parse-time
    /// rejection no program could ever catch either, and that holds
    /// equally for a malformed document (jq never gets past parsing it at
    /// all) as it does for a single undecodable string.
    pub fn decode_failure(reason: impl Into<String>) -> Self {
        Self::with_kind(reason, ErrorKind::DecodeFailure)
    }

    /// `object key "<key>" is ambiguous: ...` (#1642) — a #1620-class
    /// decode failure in its own right: two distinct undecodable (or, in
    /// YAML, complex -- #2519) keys whose display fallback collides, so
    /// keeping the second silently overwrites the first (#1385 forbids treating them as the same key,
    /// but a display-keyed map has no way to hold both). This is what
    /// `to_owned`/`materialize` raise instead, via
    /// [`super::document::resolve_display_key`]/[`super::document::DisplayKeyGuard`].
    /// [`Self::is_decode_failure`] checks the [`ErrorKind::DecodeFailure`]
    /// tag this constructor sets directly (#1840), not `message` text — this
    /// used to share a fixed-suffix convention with
    /// [`Self::invalid_path_expression`]'s own prefix constant so the two
    /// couldn't independently drift out of sync, but drifting was exactly
    /// what happened once anyway (confirmed live before that fix, #1813:
    /// this previously built its message ad hoc via `format!` at its one
    /// call site in `document.rs`, and `is_decode_failure`'s fixed literal
    /// list didn't include it — `try sort catch .` and `sort?` both wrongly
    /// treated this as an ordinary catchable error). A tag can't drift out
    /// of sync with itself the way a duplicated string constant can.
    ///
    /// Called directly (not via a `document.rs`-local wrapper, #1813
    /// review): `document.rs`'s own `resolve_display_key` -- which
    /// the generic materializers (`yq_runner.rs`'s `yaml_to_owned_value`,
    /// #1749, and `load()`'s YAML path both run on them since #2664) also go
    /// through (#2519) -- plus `eval.rs`'s `StandardJson`-only
    /// `map_values`/`pick`/`omit` arms. `EvalError` is
    /// already `pub` from `jq::mod`, so a re-exporting wrapper added an
    /// extra hop without adding any encapsulation.
    pub fn colliding_display_key(key: &str) -> Self {
        // Delegates to `Self::decode_failure` (not a second `with_kind`
        // call) so the two constructors can't independently drift out of
        // sync on which `ErrorKind` a decode failure gets tagged with --
        // exactly the class of drift #1840 introduced tags to prevent.
        Self::decode_failure(format!(
            "object key \"{key}\" is ambiguous{}",
            Self::COLLIDING_DISPLAY_KEY_SUFFIX
        ))
    }

    /// "complex or undecodable" since #2519: YAML's complex keys (`? [1]`,
    /// spelled `""` per #222) reach this raise on every materializing yq
    /// route, not only a key whose bytes would not decode.
    const COLLIDING_DISPLAY_KEY_SUFFIX: &'static str = ": a complex or undecodable key's \
         display form collides with another key of the same name and cannot be represented";

    /// Whether this is a [`Self::decode_failure`] — see #1620/#1660. Every
    /// `?`/`try`/`catch` boundary consults this so a decode failure passes
    /// through unmatched instead of being suppressed, the same way
    /// [`Self::is_invalid_path_expression`] exempts its own narrow error
    /// class without leaving the ordinary catchable `Error` channel.
    ///
    /// #1840: this used to classify purely by matching `message` against a
    /// fixed set of string literals/prefixes/suffixes, which produced two
    /// real bugs from the same root cause -- #1660 (a user's own
    /// `error("invalid escape sequence")` collided with the literal list and
    /// was wrongly forced uncatchable; live-verified against jq 1.7.1, real
    /// jq retries/catches/suppresses it as an ordinary error) and #1813 (a
    /// dynamic message, built ad hoc via `format!`, didn't match any literal
    /// in the list, so it was wrongly left catchable). Checking
    /// [`ErrorKind::DecodeFailure`] directly instead makes both classes of
    /// mistake structurally impossible: a constructor either tags its error
    /// with this `Kind` or it doesn't, there is no message text for a future
    /// literal list to miss or a legitimate user error to collide with.
    ///
    /// This costs nothing extra over the plain `Option<OwnedValue>`
    /// [`EvalErrorPayload`] replaces -- see that type's own doc comment. A
    /// dedicated boolean *field* on `EvalError` was tried first instead, but
    /// `EvalError` had no spare padding to absorb it: the extra 8 bytes
    /// propagated into `QueryResult`/`Control`'s recursive-materializer call
    /// frames and turned a previously-controlled "nesting depth exceeds
    /// limit" panic into a genuine stack overflow during unwind
    /// (`jq::lazy::tests::into_owned_panics_past_nesting_depth_limit_1021`)
    /// -- reverted in favor of `EvalErrorPayload`'s niche-sharing enum
    /// instead, which avoids that cost entirely.
    pub fn is_decode_failure(&self) -> bool {
        matches!(self.value, EvalErrorPayload::Kind(ErrorKind::DecodeFailure))
    }

    /// An evaluator-imposed resource cap or capacity guard was exceeded (#2132,
    /// #8370): `range`'s `MAX_RANGE_TOTAL`, `while`/`until`'s `MAX_LOOP_ROUNDS`
    /// and `WHILE_UNTIL_MAX_STEPS`, `reduce`/`foreach`'s
    /// `REDUCE_FOREACH_MAX_STEPS`, `repeat`'s `MAX_ITERATIONS`, a recursive
    /// `def` past `MAX_EVAL_FRAMES`, `transpose`'s output cap, `eval`'s
    /// nesting limit, or succinctly's own OOM/allocation refusals (`combinations`
    /// / `combinations(n)`, computed-index expansion, jq-mode string repetition,
    /// and `cannot_grow_array`).
    ///
    /// These are succinctly's own limits with no jq counterpart --
    /// `[range(100001)?] | length` is `100001` in jq 1.7.1, which has no cap
    /// -- so a `?`/`try` written against jq semantics cannot have meant
    /// "accept a truncated result". Letting the catch swallow the cap
    /// reopened exactly the silent-wrong-data class #2089 closed:
    /// `[range(100001)?] | length` answered `100000` at exit 0, and
    /// `def f: f; try f catch "caught"` answered `"caught"`. Tagged
    /// uncatchable instead, the same machinery as [`Self::decode_failure`]:
    /// never suppressed by `?`, never handed to `catch`, still an ordinary
    /// error to the CLI (exit 5), and still carried through `Partial` so the
    /// prefix emitted before the cap reaches the output as #2089 established.
    ///
    /// Under ADR-0018's decision order this is rule 4(b) -- matching the
    /// reference's catch semantics for an error the reference cannot raise
    /// would corrupt data -- decided identically in both modes, since the
    /// caps are not a reference behaviour in either.
    ///
    /// Ordinary user-raised or type errors are deliberately *not* this:
    /// jq keeps the prefix and catches the terminal error
    /// (`[(1,2,error("x"),3)?]` is `[1,2]`), succinctly matches it, and
    /// nothing here changes that. A user's own
    /// `error("range: maximum iterations exceeded")` stays catchable too --
    /// the tag, not the message, decides (#1660's lesson).
    pub fn resource_limit(message: impl Into<String>) -> Self {
        Self::with_kind(message, ErrorKind::ResourceLimit)
    }

    /// Whether this is a [`Self::resource_limit`] -- see there for why it is
    /// always uncatchable (#2132).
    pub fn is_resource_limit(&self) -> bool {
        matches!(self.value, EvalErrorPayload::Kind(ErrorKind::ResourceLimit))
    }

    /// Whether this error class is *always* uncatchable, with no positional
    /// nuance — [`Self::is_invalid_path_expression`],
    /// [`Self::is_decode_failure`], [`Self::is_yq_negative_index_error`]
    /// (#2254), or [`Self::is_resource_limit`] (#2132). Unlike
    /// [`Self::is_untracked_navigation_error`], which
    /// genuinely depends on *where* the error was caught (a bare postfix `?`
    /// on the primitive that raised it vs. anything else), all four mean
    /// the same thing at every call site that checks them: never suppressed
    /// by `?`, never handed to a `catch` handler. `resolve_node`'s
    /// `Expr::Try` and `Expr::Optional` arms (`?`'s two path-context
    /// dispatch sites, kept in agreement since #1746 — `expr?` is
    /// documented sugar for `try expr`) both check this today, but a future
    /// always-uncatchable error class only needs to be added here, not
    /// hand-copied into whichever `?`/`try` dispatch sites grow the same
    /// check next.
    ///
    /// The value-position dispatch points (`eval_try`/`each_try`/
    /// `try_single_generic`/`each_try_generic`), and the deleted eager path-context evaluator's
    /// own `Expr::Optional`/`Expr::Try` arms (#2270/#2289), deliberately do
    /// *not* switch to this predicate -- see
    /// [`Self::is_uncatchable_at_value_position`], which they all call
    /// instead, for why `is_invalid_path_expression()` doesn't belong there.
    pub fn is_uncatchable(&self) -> bool {
        self.is_invalid_path_expression()
            || self.is_decode_failure()
            || self.is_yq_negative_index_error()
            || self.is_resource_limit()
            || self.is_guessed_path_refusal()
            || self.is_update_collapse()
    }

    /// [`Self::is_uncatchable`], narrowed to the subset that also applies at
    /// *value* position -- a decode failure, a yq negative-index raise, or a
    /// resource-limit raise (#2132), but not
    /// [`Self::is_invalid_path_expression`]. That third condition is
    /// meaningful only in path context (`path()`/`getpath`'s own walker,
    /// `resolve_node`) and was never verified against value position, so
    /// widening a value-position dispatch point to the full
    /// `is_uncatchable()` would be an untested behavior change (#2254).
    /// Confirmed live against jq 1.7.1 that widening it is a *real* bug, not
    /// just an untested one: the deleted eager path-context evaluator's `Expr::Try`/
    /// `Expr::Optional` arms briefly used the broader `is_uncatchable()`
    /// (matching `resolve_node`'s own path-tracking-position precedent) and
    /// it wrongly made an ordinary `path(1)` call uncatchable merely because
    /// an unrelated sibling (`key`/`file_index`) elsewhere in the same pipe
    /// forced this function's own dispatch to run at all --
    /// the deleted eager path-context evaluator is itself a value-position dispatcher
    /// for any branch that isn't actually a path expression, even though it
    /// happens to run inside path-context plumbing (#2270 review, #2289).
    ///
    /// Shared by six call sites across two files, kept in agreement here
    /// rather than each hand-copying `is_decode_failure() ||
    /// is_yq_negative_index_error()`: `eval_try`/`each_try` (`eval.rs`),
    /// `try_single_generic`/`each_try_generic` (`eval_generic.rs`), and
    /// the deleted eager path-context evaluator's own `Expr::Optional`/`Expr::Try`
    /// arms (`eval.rs`).
    pub fn is_uncatchable_at_value_position(&self) -> bool {
        self.is_decode_failure()
            || self.is_yq_negative_index_error()
            || self.is_resource_limit()
            || self.is_guessed_path_refusal()
            || self.is_update_collapse()
    }

    /// `Cannot check whether <container> has a <key type> key`.
    pub fn cannot_check_has(container_type: &str, key_type: &str) -> Self {
        Self::new(format!(
            "Cannot check whether {container_type} has a {key_type} key"
        ))
    }

    /// `<a> and <b> cannot be <added|subtracted|multiplied|divided>`.
    pub fn binary_op(left: &OwnedValue, right: &OwnedValue, op: BinOp) -> Self {
        Self::pair(left, right, &format!("cannot be {}", op.participle()))
    }

    /// `<a> and <b> cannot be divided because the divisor is zero` (and the
    /// `(remainder)` variant for `%`).
    pub fn divisor_is_zero(left: &OwnedValue, right: &OwnedValue, op: BinOp) -> Self {
        Self::pair(
            left,
            right,
            &format!("cannot be {} because the divisor is zero", op.participle()),
        )
    }

    /// `cannot modulo by 0` — real yq's own wording for an integer modulo
    /// by zero (#1231), confirmed live against yq v4.53.3. Unlike jq's
    /// [`Self::divisor_is_zero`], this is a fixed sentence with no embedded
    /// operand values, and applies only to the integer case: a
    /// float-involving modulo by zero returns NaN in yq, not an error.
    pub fn yq_modulo_by_zero() -> Self {
        Self::new("cannot modulo by 0")
    }

    /// `<a> and <b> cannot have their containment checked`.
    pub fn containment_check(left: &OwnedValue, right: &OwnedValue) -> Self {
        Self::pair(left, right, "cannot have their containment checked")
    }

    /// `<a> and <b> cannot be iterated over` — jq's wording for `min`/`max`
    /// on a non-array, where both operands are the same value.
    pub fn pair_cannot_be_iterated(left: &OwnedValue, right: &OwnedValue) -> Self {
        Self::pair(left, right, "cannot be iterated over")
    }

    /// `<a> and <b> cannot be sorted, as they are not both arrays` — jq's
    /// wording for `unique_by`/`sort_by`/`group_by` on a non-array (#929).
    pub fn pair_cannot_be_sorted(left: &OwnedValue, right: &OwnedValue) -> Self {
        Self::pair(left, right, "cannot be sorted, as they are not both arrays")
    }

    /// `<v> has no keys`.
    pub fn has_no_keys(value: &OwnedValue) -> Self {
        Self::subject(value, "has no keys")
    }

    /// `<v> cannot be negated` — unary minus (`-expr`) on a non-numeric
    /// operand (#1056). Matches real jq's own dedicated wording, confirmed
    /// live against jq 1.7.1 (`-"abc"` -> `string ("abc") cannot be
    /// negated`).
    pub fn cannot_be_negated(value: &OwnedValue) -> Self {
        Self::subject(value, "cannot be negated")
    }

    /// `<v> number required` — a libm builtin (`sin`, `floor`, `cbrt`,
    /// `ldexp`, ...) on a non-number operand or argument. jq's `LIBM_DD`/
    /// `LIBM_DDD`/`LIBM_DDDD` macros all raise this one `type_error`;
    /// confirmed live against jq 1.7.1 (`"x" | sin`, `null | floor`,
    /// `ldexp(1; "a")` all print `<type> (<value>) number required`).
    pub fn number_required(value: &OwnedValue) -> Self {
        Self::subject(value, "number required")
    }

    /// `<v> halt_error/1: number required` -- `halt_error(x)` with a non-number `x`. `<v>` is
    /// the INPUT value, not `x`: jq's `f_halt_error` raises `type_error(input, ...)`
    /// (`"in" | halt_error("x")` -> `string ("in") halt_error/1: number required`, jq 1.7.1;
    /// #7441).
    pub fn halt_error_number_required(input: &OwnedValue) -> Self {
        Self::subject(input, "halt_error/1: number required")
    }

    /// `<v> has no length`.
    pub fn has_no_length(value: &OwnedValue) -> Self {
        Self::subject(value, "has no length")
    }

    /// `<v> only strings have UTF-8 byte length`.
    pub fn no_utf8_byte_length(value: &OwnedValue) -> Self {
        Self::subject(value, "only strings have UTF-8 byte length")
    }

    /// `<v> cannot be sorted, as it is not an array`.
    pub fn cannot_be_sorted(value: &OwnedValue) -> Self {
        Self::subject(value, "cannot be sorted, as it is not an array")
    }

    /// yq's `node at path [] is not an array or map (it's a !!tag)`, raised by `sort` and `sort_by` on a
    /// non-array, non-mapping (#1998). The path is fixed at `[]`: yq prints the node's lineage (`[a]`
    /// after `.a`), which succinctly does not carry to these builtins, so the text is exact for a root
    /// or literal input only (recorded in `docs/compliance/yq/limitations.md`).
    pub fn yq_node_not_an_array_or_map(tag: &str) -> Self {
        Self::new(format!(
            "node at path [] is not an array or map (it's a {tag})"
        ))
    }

    /// [`yq_node_not_an_array_or_map`](Self::yq_node_not_an_array_or_map)'s sibling for `reverse` and
    /// `shuffle`, which accept only an array (#1998).
    pub fn yq_node_not_an_array(tag: &str) -> Self {
        Self::new(format!("node at path [] is not an array (it's a {tag})"))
    }

    /// yq's refusal of a `pivot` over rows tagged `tags` (#6202), or `None` when every row is a
    /// sequence or every row a mapping. One definition for both evaluators: yq compares the rows'
    /// tags before it copies any, so rows of two tags are `sequence contains elements of <first>
    /// and <other> types`, rows that agree and are not collections (an alias row has no tag at all,
    /// so an array of aliases lands here with an empty one, and so does an empty array) are `can
    /// only pivot elements of !!seq or !!map types, received <tag>`.
    pub(crate) fn yq_pivot_refusal<S: AsRef<str>>(
        tags: impl IntoIterator<Item = S>,
    ) -> Option<Self> {
        let mut tags = tags.into_iter();
        let first = tags.next();
        let first = first.as_ref().map_or("", AsRef::as_ref);
        if let Some(other) = tags.find(|tag| tag.as_ref() != first) {
            return Some(Self::new(format!(
                "sequence contains elements of {first} and {} types",
                other.as_ref()
            )));
        }
        (first != "!!seq" && first != "!!map").then(|| {
            Self::new(format!(
                "can only pivot elements of !!seq or !!map types, received {first}"
            ))
        })
    }

    /// yq's `pivot` of something that is not a sequence (#6202): `cannot pivot node of type <tag>`.
    pub fn yq_pivot_node(tag: &str) -> Self {
        Self::new(format!("cannot pivot node of type {tag}"))
    }

    /// `<v> cannot be matched, as it is not a string`.
    pub fn cannot_be_matched(value: &OwnedValue) -> Self {
        Self::subject(value, "cannot be matched, as it is not a string")
    }

    /// `<v> can't be imploded, unicode codepoint needs to be numeric`.
    pub fn cannot_be_imploded(value: &OwnedValue) -> Self {
        Self::subject(
            value,
            "can't be imploded, unicode codepoint needs to be numeric",
        )
    }

    /// `<type> not a string or array`.
    ///
    /// jq's wording when test/match/capture's *pattern* argument is neither a
    /// string nor an array: no value preview, no parens — just the bare type
    /// name. Confirmed live against jq-1.7.1: `test(12345)` → `number not a
    /// string or array`, `test({"a":1})` → `object not a string or array`.
    pub fn not_string_or_array(type_name: &str) -> Self {
        Self::new(format!("{type_name} not a string or array"))
    }

    /// `<v> is not a string`.
    ///
    /// jq's wording when scan/gsub/sub/splits's *pattern* argument isn't a
    /// string — a genuinely different sentence from `not_string_or_array`
    /// above (test/match/capture's own pattern-type error), not just a
    /// stylistic variant: confirmed live against jq-1.7.1, `scan(1)` and
    /// `sub(1; "y")` both raise `number (1) is not a string` (#926), where
    /// `test(1)` raises `number not a string or array`. jq itself uses two
    /// different sentences for the same conceptual failure depending on
    /// which builtin family raises it, so both constructors stay separate
    /// rather than merging into one.
    pub fn is_not_a_string(value: &OwnedValue) -> Self {
        Self::subject(value, "is not a string")
    }

    /// `<v> cannot be parsed as a number`.
    pub fn cannot_parse_as_number(value: &OwnedValue) -> Self {
        Self::subject(value, "cannot be parsed as a number")
    }

    /// `<v> cannot be parsed as a boolean` — `toboolean` (jq 1.8) on anything but a boolean or the
    /// strings `"true"` and `"false"` (#7529). The value is dumped as JSON, so a control character
    /// is `\u0001` and not Rust's `\u{1}`, and every type is named with its value.
    pub fn cannot_parse_as_boolean(value: &OwnedValue) -> Self {
        Self::subject(value, "cannot be parsed as a boolean")
    }

    /// `<v> only strings can be parsed` — `fromjson` on a non-string.
    pub fn only_strings_can_be_parsed(value: &OwnedValue) -> Self {
        Self::subject(value, "only strings can be parsed")
    }

    /// `Invalid numeric literal at EOF at line 1, column <n> (while parsing
    /// '<s>')`, or `Expected JSON value (while parsing '')` for empty input.
    ///
    /// jq reaches these by handing the string to its JSON parser, so the
    /// column is the parser's position — for a single malformed token that is
    /// the end of input, i.e. the string's length in bytes. Inputs that fail
    /// *after* a complete token (`"1 2"`, `"1,2"`) get a different diagnostic
    /// from jq that succinctly does not reproduce; see
    /// `docs/compliance/jq/limitations.md`.
    pub fn invalid_numeric_literal(text: &str) -> Self {
        Self::numeric_literal_at(text, text)
    }

    /// [`Self::invalid_numeric_literal`] as jq words it for text its parser skipped a leading
    /// BOM of (#5312): the column counts what follows that one BOM, a BOM alone is
    /// `Expected JSON value`, and the message still quotes the text whole. jq mode only; yq skips up
    /// to two (#5325) and words its errors by its own decoder.
    pub fn invalid_numeric_literal_after_bom(text: &str) -> Self {
        Self::numeric_literal_at(text, text.strip_prefix('\u{feff}').unwrap_or(text))
    }

    /// `quoted` is the text the message names; `counted` is the part the column measures.
    fn numeric_literal_at(quoted: &str, counted: &str) -> Self {
        if counted.is_empty() {
            return Self::new(format!("Expected JSON value (while parsing '{quoted}')"));
        }
        Self::new(format!(
            "Invalid numeric literal at EOF at line 1, column {} (while parsing '{quoted}')",
            counted.len()
        ))
    }

    /// What jq says when `fromjson` or `tonumber` hands `text` to its JSON parser and the parser
    /// refuses it: the parser's own diagnostic, with the line and column it had reached, and
    /// `(while parsing '<text>')` after it (#5309). jq mode only.
    ///
    /// Falls back to [`Self::invalid_numeric_literal_after_bom`] for a text the port in
    /// `src/jq/parse_message.rs` reads as valid but the validator refused: a refusal is still a
    /// refusal, worded the way it was before.
    pub fn json_parse_failure(text: &str) -> Self {
        match super::parse_message::jq_parse_message(text.as_bytes()) {
            // The parser reads the whole string, but the message quotes it as a C string, so a
            // NUL ends the quotation.
            Some(message) => {
                let quoted = text.split('\0').next().unwrap_or(text);
                Self::new(format!("{message} (while parsing '{quoted}')"))
            }
            None => Self::invalid_numeric_literal_after_bom(text),
        }
    }

    /// `Invalid JSON text: <cause>` — a document the semi-index accepted that
    /// is not, in fact, valid JSON (#1194).
    ///
    /// The semi-index recovers an object's members by pairing the container's
    /// BP children two at a time, checking neither that a key is a string nor
    /// that the count is even — `json::standard::is_delim` maps `:` and `,` to
    /// the same nothing, so `{invalid}` and `{invalid: 1}` index exactly as
    /// `{"a":1}` does. Once a materializer has actually *found* such a member,
    /// this re-runs the strict validator over the same document to name the
    /// real syntax error, which is far more specific than anything
    /// reconstructible from the cursor alone.
    ///
    /// Reached only after a swallow point has already fired, so a well-formed
    /// document never pays for the pass. Same shape as the `tonumber` path in
    /// `eval.rs`, which re-parses on the error path purely to pick a better
    /// message.
    ///
    /// Positions are deliberately left out of the message: they would be
    /// relative to this document's own slice, while the caller reports a
    /// location counted in the whole file. Carrying both would print two
    /// numbers that disagree.
    ///
    /// #2286: tagged [`ErrorKind::DecodeFailure`] via [`Self::decode_failure`],
    /// not the plain [`Self::new`] this used to call. Real jq's equivalent
    /// failure is a *parse* error, raised before any filter — `?` included —
    /// ever runs; a trailing `?` was wrongly suppressing it (confirmed live
    /// against jq 1.7.1: `echo '{"a" 1}' | jq -c '.a?'` still exits 5). Every
    /// caller of this constructor (`JsonFields::malformed_member_error`,
    /// `JsonElements::malformed_element_error`, `JsonCursor::
    /// malformed_delimiter_error`) inherits the fix through this one shared
    /// site, matching the "one classification, checked everywhere via a
    /// single predicate" architecture [`Self::is_decode_failure`]'s own doc
    /// comment already established for #1840.
    ///
    /// #2877: the re-run is the *lenient* validator, jq's own accept-set,
    /// not the strict one. Every spelling lenient mode admits beyond RFC
    /// 8259 (`007`, `.5`, `1.e5`, a lone low surrogate, `+1`, `nan`,
    /// `Infinity`) is one the semi-index reads as a value without firing
    /// any swallow point, so the strict validator's first complaint about
    /// a document that also has a *real* fault (`[nan, 1 2]`) would name
    /// the `nan` jq accepts, not the missing comma jq reports.
    pub fn malformed_json_text(text: &[u8]) -> Self {
        match crate::json::validate::validate_jq_lenient(text) {
            Err(err) => Self::decode_failure(format!("Invalid JSON text: {}", err.kind)),
            // The validator disagreeing with the indexer means the two have
            // drifted apart. Report the generic form rather than claim the
            // document is fine when a swallow point has already fired.
            Ok(()) => Self::decode_failure("Invalid JSON text"),
        }
    }

    /// `<builtin>() requires numeric inputs` — `gmtime`/`localtime` on a
    /// non-number input.
    pub fn datetime_requires_number(builtin: &str) -> Self {
        Self::new(format!("{builtin}() requires numeric inputs"))
    }

    /// `error converting number of seconds since epoch to datetime` — a
    /// `gmtime`/`localtime`/`strftime`/`todate`/`tz` timestamp too extreme
    /// to convert (matches real jq's own message and, approximately, its
    /// error boundary: confirmed empirically that jq itself starts
    /// erroring once the resulting year would overflow a 32-bit int,
    /// e.g. `(7e16) | strftime(...)` errors while `(6e16) | strftime(...)`
    /// succeeds).
    pub fn datetime_out_of_range() -> Self {
        Self::new("error converting number of seconds since epoch to datetime")
    }

    /// `mktime/strftime: broken-down time value out of representable
    /// range` — checked civil-date arithmetic could not represent a
    /// broken-down-time conversion (#893, #911). jq's array fields now
    /// saturate to C `int` before that arithmetic (#3083), so ordinary
    /// extreme array elements do not reach this error. It remains distinct
    /// from [`Self::datetime_out_of_range`], which describes conversion in
    /// the opposite direction (seconds to broken-down time).
    pub fn broken_down_time_out_of_range() -> Self {
        Self::new("mktime/strftime: broken-down time value out of representable range")
    }

    /// `mktime requires array inputs`.
    pub fn mktime_requires_array() -> Self {
        Self::new("mktime requires array inputs")
    }

    /// `mktime requires parsed datetime inputs` — an array that is not a full
    /// broken-down time: shorter than 8 elements, or with a non-number among
    /// its first 8 (#5301). jq's own wording has no `/1`, unlike
    /// [`Self::requires_parsed_datetime_inputs`].
    pub fn mktime_requires_parsed_datetime() -> Self {
        Self::new("mktime requires parsed datetime inputs")
    }

    /// `<name>/1 requires parsed datetime inputs` — `strftime` or
    /// `strflocaltime` (#3046) on an input that's neither a broken-down-time
    /// array nor a raw number.
    pub fn requires_parsed_datetime_inputs(name: &str) -> Self {
        Self::new(format!("{name}/1 requires parsed datetime inputs"))
    }

    /// `<name>/1 requires a string format` — `strftime` or `strflocaltime` on a
    /// broken-down-time array with a format that is not a string (#6111).
    pub fn requires_string_format(name: &str) -> Self {
        Self::new(format!("{name}/1 requires a string format"))
    }

    /// `<name>/1: unknown system failure` — the C library's `strftime` returned 0 for
    /// `strftime` or `strflocaltime`: an empty result, or one that did not fit jq's buffer
    /// of `strlen(fmt) + 100` bytes (#5754).
    pub fn strftime_system_failure(name: &str) -> Self {
        Self::new(format!("{name}/1: unknown system failure"))
    }

    /// `date "<input>" does not match format "<fmt>"` — any `strptime`
    /// parse failure. jq reports this one wording regardless of which
    /// format specifier the input failed to satisfy.
    pub fn strptime_no_match(input: &str, fmt: &str) -> Self {
        Self::new(format!(r#"date "{input}" does not match format "{fmt}""#))
    }

    /// `<a> and <b> <phrase>`.
    fn pair(left: &OwnedValue, right: &OwnedValue, phrase: &str) -> Self {
        Self::new(format!(
            "{} and {} {phrase}",
            describe(left),
            describe(right)
        ))
    }

    /// `<v> <phrase>`.
    fn subject(value: &OwnedValue, phrase: &str) -> Self {
        Self::new(format!("{} {phrase}", describe(value)))
    }
}

/// Asserts, in debug builds only, that a materialization raised nothing but a
/// [`EvalError::decode_failure`]-tagged error (#2334).
///
/// This pins the premise the whole `optional`-suppression routing audit rests
/// on. `eval::suppresses` is `optional && !e.is_decode_failure()`, so as long
/// as `to_owned`/`to_owned_cursor`/`collect_cursors_checked` can *only* raise
/// decode failures, routing one of their call sites through
/// `to_owned_or_suppress!`/`owned_or_suppress!`/`suppress_or_raise` and leaving
/// it as a bare `QueryResult::Error(e)` produce byte-identical output. That is
/// exactly why the #2231 -> #2280 -> #2327 lineage kept recurring: no
/// behavioural test can fail when a site is left unrouted, so a missed site
/// costs nothing until an auditor happens to read that function. #2327's own
/// pinning test (`test_optional_ignored_sites_2327`) asserts exit 5 both with
/// and without a trailing `?` -- it records the non-difference, and by
/// construction cannot detect the invariant regressing.
///
/// The premise held when this was written: every error path in the family is
/// `decode_failure` (`eval::to_owned_at_depth`,
/// `eval_generic::to_owned_at_depth`/`to_owned_cursor_at_depth`), the
/// `malformed_delimiter/member/element_error` trio (#2286 retagged the last of
/// them via [`EvalError::malformed_json_text`]), and
/// [`EvalError::colliding_display_key`], which delegates to
/// [`EvalError::decode_failure`]. The day that stops being true -- someone adds
/// a genuinely suppressible error kind to one of these walks -- the
/// routed/unrouted distinction starts changing output at every call site at
/// once, silently. This assert makes that day a loud debug-build failure
/// instead, pointing at `tests/jq_optional_suppression_audit.rs` for the sites
/// that then need re-adjudicating.
///
/// Same shape as `Item::into_owned_from_owned_producer`'s own `debug_assert!`
/// (#2025) and for the same reason: a hand-derived claim that nothing but
/// review was keeping true.
///
/// [`EvalError::colliding_display_key`] again. The `load` builtin's YAML path
/// used to be a hand-written walk (`yaml_value_to_owned_checked`) with those
/// same two constructors, which #2334's review found outside both halves of
/// the guard because its name hid the `to_owned` in the middle; since #2664 it
/// is `eval_generic::to_owned_yaml_cursor`, which asserts at its own depth-0
/// entry, as does the CLI's input route that calls it.
///
/// Called from the depth-0 entry points only, never the recursive
/// `*_at_depth` inner calls -- one assert per materialization, not one per
/// node.
#[inline]
pub(crate) fn debug_assert_materialization_error<T>(result: &Result<T, EvalError>) {
    debug_assert!(
        !matches!(result, Err(e) if !e.is_decode_failure()),
        "#2334: a materialization raised a non-decode-failure error, which \
         `eval::suppresses` *can* suppress -- the `optional`-routing audit in \
         tests/jq_optional_suppression_audit.rs assumes it never can. Every \
         raw materialization site in a live-`optional` function now needs \
         re-adjudicating, not just this one."
    );
}

impl core::fmt::Display for EvalError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{}", self.message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(v: &str) -> OwnedValue {
        OwnedValue::String(v.to_string().into())
    }

    #[test]
    fn dump_under_the_budget_is_verbatim() {
        // 14 bytes including the quotes — jq's errbuf holds exactly this.
        assert_eq!(dump_truncated(&s("abcdefghijkl")), "\"abcdefghijkl\"");
    }

    #[test]
    fn dump_over_the_budget_keeps_eleven_bytes() {
        assert_eq!(dump_truncated(&s("abcdefghijklm")), "\"abcdefghij...");
        assert_eq!(dump_truncated(&s("abcdefghijklmn")), "\"abcdefghij...");
    }

    #[test]
    fn dump_truncation_counts_bytes_not_characters() {
        // Five 2-byte characters plus the opening quote is exactly 11 bytes,
        // so this cut lands on a character boundary just as jq's does.
        assert_eq!(dump_truncated(&s("ααααααααα")), "\"ααααα...");
    }

    #[test]
    fn dump_truncation_that_splits_a_character_backs_up_to_its_start_7524() {
        // jq 1.7.1 cuts mid-character here and its message holds U+FFFD; jq 1.8 (jqlang/jq#3249)
        // moves the cut back to the character start, and so do we (#7524, which reversed #6434).
        assert_eq!(dump_truncated(&s("あああああ")), "\"あああ...");
        assert_eq!(dump_truncated(&s("a😀😀😀")), "\"a😀😀...");
        assert_eq!(dump_truncated(&s("abc😀😀😀")), "\"abc😀...");
        assert_eq!(dump_truncated(&s("abcd😀😀😀")), "\"abcd😀...");
        // A cut on a boundary writes none.
        assert_eq!(dump_truncated(&s("ab😀😀😀")), "\"ab😀😀...");
        // One rule in both modes: a yq-mode message that cuts a value uses jq's convention.
        assert_eq!(
            dump_truncated_with(EvalTag::Yq, &s("あああああ")),
            "\"あああ..."
        );
    }

    /// The preview must cost a bounded amount of work, not a copy of the value.
    ///
    /// [`dump_truncated`] is the reason: jq builds the whole dump and throws all
    /// but 14 bytes away, which for succinctly would mean serialising a 100 MB
    /// operand to produce a 14-byte message. The sink is what prevents that, so
    /// pin the sink directly — a `dump_truncated` result is short either way and
    /// would not catch a regression here (#358).
    #[test]
    fn preview_sink_copies_at_most_its_cap() {
        use core::fmt::Write;

        // A single oversized `write_str` is the case that matters: the streaming
        // writer hands a long JSON string over as one span.
        let mut sink = PreviewSink::new(14);
        let huge = "x".repeat(1_000_000);
        assert!(sink.write_str(&huge).is_err(), "should stop the writer");
        assert!(sink.overflowed);
        assert_eq!(sink.buf.len(), 14, "must not copy beyond the cap");

        // An exactly-fitting dump completes without reporting overflow, which is
        // what lets a 14-byte dump through verbatim.
        let mut sink = PreviewSink::new(14);
        assert!(sink.write_str("12345678901234").is_ok());
        assert!(!sink.overflowed);
        assert_eq!(sink.buf, "12345678901234");
        // One more byte tips it over.
        assert!(sink.write_str("5").is_err());
        assert!(sink.overflowed);

        // Multi-byte characters are cut back to a boundary, never split.
        let mut sink = PreviewSink::new(14);
        let _ = sink.write_str(&"あ".repeat(20)); // 3 bytes each: 12 < 14 < 15
        assert_eq!(sink.buf, "ああああ", "cut back to a char boundary");
        assert!(sink.buf.len() <= 14);
    }

    /// #930: an infinite `NumberLiteral` reaching `dump_truncated` now
    /// renders its own source text (rather than the unconditional `"null"`
    /// this whole area used to take) via `format_number_jq_compat` - which,
    /// same spirit as `preview_sink_copies_at_most_its_cap` above, must stay
    /// bounded even if the document's mantissa is enormous, since almost
    /// none of it will ever be visible past `dump_truncated`'s own budget.
    #[test]
    fn dump_truncated_bounds_an_overflowed_literal_with_a_huge_mantissa() {
        let mantissa = "9".repeat(2_000_000);
        let literal: Box<str> = format!("{mantissa}.5e400").into();
        let value = OwnedValue::NumberLiteral(
            super::super::value::NumberRepr::Float(f64::INFINITY),
            literal.into(),
        );
        let result = dump_truncated(&value);
        assert!(
            result.len() < 100,
            "must not render anywhere near the full 2,000,000-digit mantissa: got {} bytes",
            result.len()
        );
        assert!(result.starts_with("9.999999999"), "got: {result}");
        assert!(result.ends_with("..."), "must be truncated: {result}");
    }

    /// #1304/#5508: a near-zero literal with a huge saturated exponent. It
    /// used to echo the whole exponent digit string (bounded only by
    /// `dump_truncated`'s `PreviewSink`); jq prints it clamped to decNumber's
    /// floor, which is short whatever the input, so nothing is left to cut.
    #[test]
    fn dump_truncated_bounds_a_near_zero_literal_with_a_huge_saturated_exponent() {
        let exponent = "9".repeat(100_000);
        let literal: Box<str> = format!("0.005e-{exponent}").into();
        let value =
            OwnedValue::NumberLiteral(super::super::value::NumberRepr::Float(0.0), literal.into());
        assert_eq!(dump_truncated(&value), "0E-1147483646");
    }

    /// #930 review: `from_value`'s non-string branch used `OwnedValue::to_json`,
    /// which is the *real-output* convention (RFC-8259-safe `null` for a
    /// non-finite float) - wrong for `error(v)`'s message, which (like
    /// `describe`/`dump_truncated` above) isn't JSON and should show jq's
    /// real preview text instead. Oracle-verified: `error(infinite)`
    /// uncaught reports `1.7976931348623157e+308` in real jq, not `null`.
    #[test]
    fn from_value_renders_infinite_float_like_jq_not_as_null() {
        assert_eq!(
            EvalError::from_value(OwnedValue::Float(f64::INFINITY)).message,
            "1.7976931348623157e+308"
        );
        assert_eq!(
            EvalError::from_value(OwnedValue::Float(f64::NEG_INFINITY)).message,
            "-1.7976931348623157e+308"
        );
        // NaN still has no literal to fall back to either way - unchanged.
        assert_eq!(
            EvalError::from_value(OwnedValue::Float(f64::NAN)).message,
            "null"
        );
        // A container holding a non-finite field renders it the same way,
        // not just a bare top-level value.
        let mut obj = indexmap::IndexMap::new();
        obj.insert("a".to_string(), OwnedValue::Float(f64::INFINITY));
        obj.insert("b".to_string(), OwnedValue::String("x".to_string().into()));
        assert_eq!(
            EvalError::from_value(OwnedValue::Object(obj.into())).message,
            r#"{"a":1.7976931348623157e+308,"b":"x"}"#
        );
        // `from_value`'s message is the whole value, not a truncated
        // preview - unlike `dump_truncated`'s budget above.
        let long = "x".repeat(100);
        assert_eq!(
            EvalError::from_value(s(&long)).message,
            long,
            "a string payload is used as-is, unmodified and untruncated"
        );
    }

    #[test]
    fn index_message_quotes_string_keys_and_names_other_kinds() {
        assert_eq!(
            EvalError::cannot_index("number", &s("foo")).message,
            "Cannot index number with string \"foo\""
        );
        assert_eq!(
            EvalError::cannot_index("number", &OwnedValue::Int(0)).message,
            "Cannot index number with number"
        );
        assert_eq!(
            EvalError::cannot_index("object", &OwnedValue::Null).message,
            "Cannot index object with null"
        );
    }

    /// `path(1)` reports `result 1`, not `result number (1)` — the bare
    /// dump, unlike `describe`'s `<type> (<dump>)` shape used elsewhere.
    #[test]
    fn invalid_path_expression_embeds_the_bare_dump() {
        assert_eq!(
            EvalError::invalid_path_expression(&OwnedValue::Int(1)).message,
            "Invalid path expression with result 1"
        );
        assert_eq!(
            EvalError::invalid_path_expression(&s("ab")).message,
            "Invalid path expression with result \"ab\""
        );
    }

    /// #2179: long results are truncated wider than every other embedded
    /// value (`DUMP_KEEP_WIDE` = 26 bytes, not the shared `DUMP_KEEP` = 11) —
    /// jq's own `PATH_END` case uses `char errbuf[30]`, not `errbuf[15]`,
    /// confirmed against jq 1.7.1's C source and live-verified: 26 bytes of
    /// the dump (opening quote plus 25 characters here) then `...`.
    #[test]
    fn invalid_path_expression_truncates_a_long_result() {
        let long = "a".repeat(40);
        let kept: String = "a".repeat(25);
        assert_eq!(
            EvalError::invalid_path_expression(&s(&long)).message,
            format!("Invalid path expression with result \"{kept}...")
        );
    }

    /// #2179: `invalid_path_expression_near_access`'s `container` argument
    /// uses the same wide (26-byte) truncation as `invalid_path_expression`
    /// above -- jq's `INDEX`/`INDEX_OPT` case truncates it with
    /// `char objbuf[30]`, not `errbuf[15]`.
    #[test]
    fn invalid_path_expression_near_access_truncates_a_long_container() {
        let long = "a".repeat(40);
        let kept: String = "a".repeat(25);
        assert_eq!(
            EvalError::invalid_path_expression_near_access(&OwnedValue::Int(1), &s(&long)).message,
            format!("Invalid path expression near attempt to access element 1 of \"{kept}...")
        );
    }

    /// #2179: unlike its own sibling `container` argument, `element` keeps
    /// the narrow (11-byte) truncation -- jq's `INDEX`/`INDEX_OPT` case
    /// truncates it with `char keybuf[15]`, the same width every
    /// `describe`-shaped message uses.
    #[test]
    fn invalid_path_expression_near_access_element_stays_narrow() {
        let long = "a".repeat(20);
        let kept: String = "a".repeat(10);
        assert_eq!(
            EvalError::invalid_path_expression_near_access(&s(&long), &OwnedValue::Int(1)).message,
            format!("Invalid path expression near attempt to access element \"{kept}... of 1")
        );
    }

    /// #2179: `invalid_path_expression_near_iterate`'s `container` argument
    /// uses the same wide (26-byte) truncation as the two constructors
    /// above -- jq's `EACH`/`EACH_OPT` case truncates it with
    /// `char errbuf[30]`, not `errbuf[15]`.
    #[test]
    fn invalid_path_expression_near_iterate_truncates_a_long_container() {
        let long = "a".repeat(40);
        let kept: String = "a".repeat(25);
        assert_eq!(
            EvalError::invalid_path_expression_near_iterate(&s(&long)).message,
            format!("Invalid path expression near attempt to iterate through \"{kept}...")
        );
    }

    #[test]
    fn index_keys_are_not_truncated() {
        let key = "aaaaaaaaaaaaaaaaaaaa";
        assert_eq!(
            EvalError::cannot_index("number", &s(key)).message,
            format!("Cannot index number with string \"{key}\"")
        );
    }

    /// #5817: a key of 30 bytes or more is left out of the message, counted in bytes (jq 1.7.1:
    /// 29 `k` or 14 `\u{e9}` keep it, 30 `k` or 15 `\u{e9}` drop it).
    #[test]
    fn a_long_index_key_is_left_out_of_the_message_5817() {
        for (key, kept) in [
            ("k".repeat(29), true),
            ("k".repeat(30), false),
            ("\u{e9}".repeat(14), true),
            ("\u{e9}".repeat(15), false),
        ] {
            let expected = if kept {
                format!("Cannot index array with string \"{key}\"")
            } else {
                String::from("Cannot index array with string")
            };
            assert_eq!(EvalError::cannot_index("array", &s(&key)).message, expected);
            assert_eq!(
                EvalError::cannot_index_with_field("array", &key).message,
                expected
            );
        }
    }

    /// #7450: the key is written with a C `%s`, which stops at a NUL byte; the length that leaves
    /// a long key out is the whole key's.
    #[test]
    fn an_index_key_stops_at_its_nul_7450() {
        for (key, want) in [
            ("a\0b", "Cannot index array with string \"a\""),
            ("\0", "Cannot index array with string \"\""),
            ("\u{e9}\0x", "Cannot index array with string \"\u{e9}\""),
        ] {
            assert_eq!(EvalError::cannot_index("array", &s(key)).message, want);
            assert_eq!(
                EvalError::cannot_index_with_field("array", key).message,
                want
            );
        }
        let long = format!("a\0{}", "b".repeat(28));
        assert_eq!(
            EvalError::cannot_index("array", &s(&long)).message,
            "Cannot index array with string"
        );
    }

    /// The object-key refusal names the kind and previews the value, and the
    /// preview is truncated like every other — a long key is what jq reports
    /// as `number (12345678901...)`, not in full.
    #[test]
    fn object_key_message_names_the_kind_and_truncates_the_preview() {
        assert_eq!(
            EvalError::cannot_use_as_object_key(&OwnedValue::Int(0)).message,
            "Cannot use number (0) as object key"
        );
        assert_eq!(
            EvalError::cannot_use_as_object_key(&OwnedValue::Null).message,
            "Cannot use null (null) as object key"
        );
        assert_eq!(
            EvalError::cannot_use_as_object_key(&OwnedValue::Int(12345678901234567)).message,
            "Cannot use number (12345678901...) as object key"
        );
    }

    #[test]
    fn modulo_reports_itself_as_remainder_division() {
        assert_eq!(
            EvalError::binary_op(&OwnedValue::Int(1), &s("a"), BinOp::Modulo).message,
            "number (1) and string (\"a\") cannot be divided (remainder)"
        );
        assert_eq!(
            EvalError::divisor_is_zero(&OwnedValue::Int(1), &OwnedValue::Int(0), BinOp::Divide)
                .message,
            "number (1) and number (0) cannot be divided because the divisor is zero"
        );
    }

    #[test]
    fn numeric_literal_column_is_the_byte_length() {
        assert_eq!(
            EvalError::invalid_numeric_literal("0x10").message,
            "Invalid numeric literal at EOF at line 1, column 4 (while parsing '0x10')"
        );
        assert_eq!(
            EvalError::invalid_numeric_literal("").message,
            "Expected JSON value (while parsing '')"
        );
    }

    /// #5312: the column starts after a leading BOM, which the message still quotes.
    #[test]
    fn numeric_literal_column_skips_a_leading_bom_5312() {
        // The plain constructor (yq's) counts the whole text.
        assert_eq!(
            EvalError::invalid_numeric_literal("\u{feff}0x10").message,
            "Invalid numeric literal at EOF at line 1, column 7 (while parsing '\u{feff}0x10')"
        );
        assert_eq!(
            EvalError::invalid_numeric_literal_after_bom("\u{feff}0x10").message,
            "Invalid numeric literal at EOF at line 1, column 4 (while parsing '\u{feff}0x10')"
        );
        assert_eq!(
            EvalError::invalid_numeric_literal_after_bom("\u{feff}\u{feff}1").message,
            "Invalid numeric literal at EOF at line 1, column 4 (while parsing '\u{feff}\u{feff}1')"
        );
        assert_eq!(
            EvalError::invalid_numeric_literal_after_bom("\u{feff}").message,
            "Expected JSON value (while parsing '\u{feff}')"
        );
    }

    #[test]
    fn internal_errors_carry_no_payload_but_catch_sees_the_message() {
        let err = EvalError::cannot_iterate_with(EvalTag::Jq, &OwnedValue::Int(1));
        assert_eq!(err.message, "Cannot iterate over number (1)");
        assert_eq!(err.value, EvalErrorPayload::None);
        assert_eq!(
            err.payload(),
            OwnedValue::String("Cannot iterate over number (1)".to_string().into())
        );
    }

    /// #1840: `EvalErrorPayload`'s whole reason for existing is riding along
    /// in the same space `Option<OwnedValue>` already used -- verify that
    /// empirically rather than trusting the doc comment's claim, and pin
    /// `EvalError`'s own size so a future change to either type can't
    /// silently regress it back into the #1021 stack-overflow class of bug
    /// (see `jq::lazy::tests::into_owned_panics_past_nesting_depth_limit_1021`,
    /// which exercises the actual regression this guards).
    #[test]
    fn eval_error_payload_is_no_larger_than_the_option_it_replaces() {
        assert_eq!(
            core::mem::size_of::<EvalErrorPayload>(),
            core::mem::size_of::<Option<OwnedValue>>(),
            "EvalErrorPayload must not be larger than the Option<OwnedValue> it replaces"
        );
    }

    // 32-bit targets shrink String/OwnedValue's pointer-sized fields, so this
    // exact byte count doesn't hold there -- matches this crate's existing
    // convention for exact-size assertions (e.g. `trees::bp`'s own
    // `#[cfg(target_pointer_width = "64")]`-gated tests).
    //
    // Re-derived for #3000 (96 -> 56), not bumped: `EvalError` is
    // `message: String` (24) + `value: EvalErrorPayload`, and
    // `EvalErrorPayload` rides in `Option<OwnedValue>`'s space (the pin
    // directly above asserts exactly that). #3000 boxed
    // `OwnedValue::Object`'s map, taking `OwnedValue` from 72 to 32 bytes,
    // so the payload went 72 -> 32 and the struct 96 -> 56. Shrinking is the
    // *safe* direction for what this guards: the hazard is growth, which
    // deepens every recursive frame that carries an `EvalError` until
    // `into_owned_panics_past_nesting_depth_limit_1021`'s controlled panic
    // becomes a stack overflow. That test still panics in a controlled way
    // at 56.
    #[test]
    #[cfg(target_pointer_width = "64")]
    fn eval_error_size_is_pinned_for_the_1021_stack_overflow_fix() {
        assert_eq!(
            core::mem::size_of::<EvalError>(),
            56,
            "EvalError's size regressed -- see #1021's doc comment on EvalErrorPayload \
             for why an 8-byte increase here turns a controlled panic into a stack overflow"
        );
    }

    /// #1216: a truncated multi-byte character hex-escapes each raw byte,
    /// matching real yq's own Go-`%q`-style escaping (live-verified,
    /// tests/yq_cli_tests.rs's own `_1216`-suffixed CLI tests carry the
    /// oracle comparison) -- this is the unit-level equivalent, pinning
    /// `quote_bytes_go_style` directly rather than only through `@urid`.
    #[test]
    fn quote_bytes_go_style_hex_escapes_a_truncated_multibyte_character() {
        // 中 = E4 B8 AD, truncated to its first two bytes.
        assert_eq!(quote_bytes_go_style(b"%\xe4\xb8"), r#""%\xe4\xb8""#);
        // 4-byte character (outside the BMP), truncated the same way.
        assert_eq!(quote_bytes_go_style(b"%\xf0\x9f"), r#""%\xf0\x9f""#);
    }

    #[test]
    fn quote_bytes_go_style_leaves_a_complete_character_unescaped() {
        // é = C3 A9, not truncated at all.
        assert_eq!(quote_bytes_go_style("%é".as_bytes()), "\"%é\"");
    }

    #[test]
    fn quote_bytes_go_style_escapes_special_ascii_like_rust_debug() {
        assert_eq!(quote_bytes_go_style(br#"%"y"#), r#""%\"y""#);
        assert_eq!(quote_bytes_go_style(br"%\y"), r#""%\\y""#);
        assert_eq!(quote_bytes_go_style(b"%\ty"), r#""%\ty""#);
    }

    /// #6925: a control character or one Go does not print is written as Go writes it, as yq v4.53.3
    /// does for `@urid` (`"%\x01"`, `"%\x7f"`, `"%\u00ad"`), not as Rust's `Debug` does.
    #[test]
    fn quote_bytes_go_style_escapes_control_characters_as_go_does_6925() {
        assert_eq!(quote_bytes_go_style(b"%\x01"), r#""%\x01""#);
        assert_eq!(quote_bytes_go_style(b"%\x7f"), r#""%\x7f""#);
        assert_eq!(quote_bytes_go_style("%\u{ad}".as_bytes()), r#""%\u00ad""#);
        assert_eq!(quote_bytes_go_style(b"%\x00"), r#""%\x00""#);
    }

    #[test]
    fn quote_bytes_go_style_handles_empty_and_ascii_only() {
        assert_eq!(quote_bytes_go_style(b""), "\"\"");
        assert_eq!(quote_bytes_go_style(b"%"), "\"%\"");
        assert_eq!(quote_bytes_go_style(b"%y"), "\"%y\"");
    }

    /// A run of genuinely invalid bytes (not just an incomplete valid
    /// prefix) also hex-escapes, one `\xHH` per byte -- `error_len()`'s
    /// `Some(n)` branch, not just its `None` (ran-out-of-input) branch
    /// `quote_bytes_go_style`'s other tests exercise.
    #[test]
    fn quote_bytes_go_style_escapes_genuinely_invalid_bytes() {
        // 0xFF is never a valid UTF-8 lead byte at all.
        assert_eq!(quote_bytes_go_style(b"%\xff"), r#""%\xff""#);
        assert_eq!(quote_bytes_go_style(b"%\xff\xfe"), r#""%\xff\xfe""#);
    }

    /// #6726: jq 1.8.2's `@urid` error text. A dump of at most 29 bytes is whole; a longer one keeps its
    /// first 25 bytes cut back to a character boundary (never a U+FFFD), then `...` and the closing
    /// quote. Every row captured from jq 1.8.2 over `@urid`.
    #[test]
    fn urid_not_a_valid_uri_encoding_truncates_as_jq_1_8_2_does_6726() {
        let a = |n: usize| "a".repeat(n);
        for (text, shown) in [
            ("%".to_string(), "\"%\"".to_string()),
            ("abc%".to_string(), "\"abc%\"".to_string()),
            // 29 bytes of dump: whole. 30: cut.
            (format!("%{}", a(26)), format!("\"%{}\"", a(26))),
            (format!("%{}", a(27)), format!("\"%{}...\"", a(23))),
            (format!("%{}", a(40)), format!("\"%{}...\"", a(23))),
            // The cut never splits a character (here an `\u{e9}` that would straddle byte 25).
            (
                format!("{}\u{e9}%tail...more", a(21)),
                format!("\"{}\u{e9}%...\"", a(21)),
            ),
            (
                format!("{}\u{e9}%tail...more", a(22)),
                format!("\"{}\u{e9}...\"", a(22)),
            ),
            (
                format!("{}\u{e9}%tail...more", a(23)),
                format!("\"{}...\"", a(23)),
            ),
            (
                format!("{}\u{e9}%tail...more", a(24)),
                format!("\"{}...\"", a(24)),
            ),
            // The dump is JSON: control characters and quotes are escaped before it is cut.
            (
                "%\n\t\\xxxxxxxxxxxxxxxxxxxxxxxxxxxxxx".to_string(),
                "\"%\\n\\t\\\\xxxxxxxxxxxxxxxxx...\"".to_string(),
            ),
            (
                "\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}%".to_string(),
                "\"\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}\u{1f600}...\"".to_string(),
            ),
        ] {
            assert_eq!(
                EvalError::urid_not_a_valid_uri_encoding(&text).message,
                format!("string ({shown}) is not a valid uri encoding"),
                "{text:?}"
            );
        }
    }

    #[test]
    fn urid_invalid_escape_message_matches_1216_wording() {
        assert_eq!(
            EvalError::urid_invalid_escape(b"%\xe4\xb8").message,
            r#"invalid URL escape "%\xe4\xb8""#
        );
    }

    /// #3267: a navigation refusal the path resolver only guessed at is made
    /// uncatchable at both predicates without losing jq's wording, and any
    /// other error passes through as is.
    #[test]
    fn guessed_path_refusal_is_uncatchable_everywhere_and_keeps_its_wording_3267() {
        let caught = EvalError::invalid_path_expression_near_access(
            &OwnedValue::String("a".into()),
            &OwnedValue::Null,
        );
        assert!(caught.is_untracked_navigation_error());
        assert!(!caught.is_uncatchable());
        let message = caught.message.clone();

        let refusal = caught.into_guessed_path_refusal();
        assert!(refusal.is_guessed_path_refusal());
        assert!(refusal.is_uncatchable());
        assert!(
            refusal.is_uncatchable_at_value_position(),
            "jq may not have raised at all, so value position must not catch it either"
        );
        assert!(!refusal.is_untracked_navigation_error());
        assert_eq!(refusal.message, message, "jq's own wording survives");

        // Anything else is handed back untouched.
        let user = EvalError::new("boom");
        assert_eq!(
            user.clone().into_guessed_path_refusal().message,
            user.message
        );
        assert!(!user.into_guessed_path_refusal().is_uncatchable());
    }

    /// #3579: the terminal "with result" refusal raised as a guess keeps jq's
    /// wording and is uncatchable at both predicates. The reclassifier above
    /// cannot do this one -- it converts only the "near attempt to ..." family
    /// -- and a caught guess is a write jq makes, silently dropped.
    #[test]
    fn guessed_terminal_refusal_is_uncatchable_and_keeps_its_wording_3579() {
        let genuine = EvalError::invalid_path_expression(&OwnedValue::Null);
        assert!(genuine.is_invalid_path_expression());
        assert!(!genuine.is_guessed_path_refusal());
        assert!(
            !genuine.is_uncatchable_at_value_position(),
            "jq's own terminal refusal is an ordinary error at value position"
        );
        // The reclassifier leaves it alone, which is why the constructor exists.
        assert!(!genuine
            .clone()
            .into_guessed_path_refusal()
            .is_guessed_path_refusal());

        let guessed = EvalError::invalid_path_expression_guessed(&OwnedValue::Null);
        assert!(guessed.is_guessed_path_refusal());
        assert!(guessed.is_uncatchable());
        assert!(guessed.is_uncatchable_at_value_position());
        assert_eq!(
            guessed.message, genuine.message,
            "jq's own wording survives"
        );
        assert_eq!(guessed.message, "Invalid path expression with result null");
    }

    /// #2132: a resource-limit raise is uncatchable at both predicates, and
    /// a user's own `error(..)` carrying the identical *message* is not --
    /// the tag decides, never the text. That second half is the #1660 class
    /// of bug `ErrorKind` exists to make structurally impossible: a
    /// message-matching classifier once forced a user's
    /// `error("invalid escape sequence")` uncatchable because it collided
    /// with a literal list.
    #[test]
    fn resource_limit_is_uncatchable_by_tag_not_message_2132() {
        let capped = EvalError::resource_limit("range: maximum iterations exceeded");
        assert!(capped.is_resource_limit());
        assert!(capped.is_uncatchable());
        assert!(capped.is_uncatchable_at_value_position());
        // Not any *other* kind: the predicates must not overlap.
        assert!(!capped.is_decode_failure());
        assert!(!capped.is_invalid_path_expression());

        let user = EvalError::new("range: maximum iterations exceeded");
        assert!(!user.is_resource_limit());
        assert!(!user.is_uncatchable());
        assert!(!user.is_uncatchable_at_value_position());

        // Message text is unchanged by the tag -- every existing
        // message-asserting test stays valid.
        assert_eq!(capped.message, user.message);
    }

    /// #8392: streaming `dump_truncated_at` (`PreviewSink`) matches full-dump-then-truncate
    /// byte-for-byte across exact boundaries, multi-byte UTF-8, escapes, numbers with literals,
    /// empty containers, and nested arrays/objects in both jq and yq modes.
    #[test]
    fn dump_truncated_matches_full_dump_then_truncate_across_edge_cases_8392() {
        let full_then_trunc = |tag: EvalTag, v: &OwnedValue, budget: usize, keep: usize| {
            let mut full = String::new();
            let _ = stream_value_preview(tag, v, &mut full);
            if full.len() <= budget {
                return full;
            }
            let cut = floor_char_boundary(&full, keep, 0);
            full.truncate(cut);
            full.push_str("...");
            full
        };

        let mut nested_obj = super::super::value::ObjectMap::new();
        nested_obj.insert(
            "k".to_string(),
            OwnedValue::array_from(vec![s("abc"), OwnedValue::Int(12345)]),
        );
        nested_obj.insert("z".to_string(), OwnedValue::Bool(true));

        let lit_num =
            OwnedValue::NumberLiteral(super::super::value::NumberRepr::Float(1.0), "1.000".into());
        let long_lit = OwnedValue::NumberLiteral(
            super::super::value::NumberRepr::Float(1.2345678901234567),
            "1.2345678901234567890".into(),
        );

        let cases = [
            OwnedValue::Null,
            OwnedValue::Bool(true),
            OwnedValue::Bool(false),
            OwnedValue::Int(0),
            OwnedValue::Int(-1234567890123456),
            OwnedValue::Float(1.5),
            lit_num,
            long_lit,
            OwnedValue::array(),
            OwnedValue::Object(super::super::value::ObjectMap::new()),
            s(""),
            s("abcdefghijkl"),                 // 14 bytes (exact narrow budget)
            s("abcdefghijklm"),                // 15 bytes (1 past narrow budget)
            s("abcdefghijklmnopqrstuvwxyz0"),  // 29 bytes (exact wide budget)
            s("abcdefghijklmnopqrstuvwxyz01"), // 30 bytes (1 past wide budget)
            s("ααααααααα"),                    // 2-byte UTF-8 on boundary
            s("ああああああああああああ"),     // 3-byte UTF-8 split at narrow & wide
            s("a😀😀😀😀😀😀😀😀"),            // 4-byte UTF-8 split at narrow & wide
            s("abcdefghi\"x"),                 // quote escape straddling byte 11
            s("abcdefghij\nx"),                // \n escape straddling byte 11
            s("abcdefg\u{0000}x"),             // \u0000 escape straddling byte 11
            s("a\x08\x0c\t\r\n\\\"end0123456789"),
            OwnedValue::array_from(vec![
                OwnedValue::Int(1),
                OwnedValue::Int(2),
                OwnedValue::Int(3),
                OwnedValue::Int(4),
                OwnedValue::Int(5),
                OwnedValue::Int(6),
            ]),
            OwnedValue::Object(nested_obj),
        ];

        for tag in [EvalTag::Jq, EvalTag::Yq] {
            for value in &cases {
                assert_eq!(
                    dump_truncated_with(tag, value),
                    full_then_trunc(tag, value, DUMP_BUDGET, DUMP_KEEP),
                    "narrow mismatch for {tag:?}: {value:?}"
                );
                assert_eq!(
                    dump_truncated_wide_with(tag, value),
                    full_then_trunc(tag, value, DUMP_BUDGET_WIDE, DUMP_KEEP_WIDE),
                    "wide mismatch for {tag:?}: {value:?}"
                );
            }
        }
    }

    /// #8392: `dump_truncated_with` and `dump_truncated_wide_with` stop at the preview budget on
    /// both an exponential 2^30 shared DAG and a 10,000-deep nested array without blowing up
    /// memory or stack.
    #[test]
    fn dump_truncated_bounds_shared_dag_and_deep_nesting_8392() {
        let mut dag =
            OwnedValue::NumberLiteral(super::super::value::NumberRepr::Float(1.0), "1.000".into());
        for i in 0..30 {
            dag = OwnedValue::array_from(vec![dag.clone(), OwnedValue::Int(i), dag]);
        }
        assert_eq!(dump_truncated_with(EvalTag::Jq, &dag), "[[[[[[[[[[[...");
        assert_eq!(
            dump_truncated_wide_with(EvalTag::Jq, &dag),
            "[[[[[[[[[[[[[[[[[[[[[[[[[[..."
        );

        let mut deep = OwnedValue::Int(1);
        for _ in 0..10_000 {
            deep = OwnedValue::array_from(vec![deep]);
        }
        assert_eq!(dump_truncated_with(EvalTag::Jq, &deep), "[[[[[[[[[[[...");
        assert_eq!(
            dump_truncated_wide_with(EvalTag::Jq, &deep),
            "[[[[[[[[[[[[[[[[[[[[[[[[[[..."
        );
        // Unwind iteratively so dropping 10,000 nested arrays cannot overflow a small test stack.
        while let OwnedValue::Array(arr) = deep {
            deep = arr.into_iter().next().unwrap_or(OwnedValue::Null);
        }
    }
}
