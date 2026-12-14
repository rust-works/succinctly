//! jq 1.7.1's JSON text parser, `jv_parse.c`, driven a byte at a time: the parser half of
//! ADR-0033's reader model (#7987, step 3; decision 4).
//!
//! It is a port of `parser_init`, `parser_reset`, `jv_parser_set_buf` (the byte-order-mark
//! matcher), `scan`, `parse_token`, `check_literal`, `found_string`, `parse_check_done`,
//! `jv_parser_next` (the fault path and the end-of-input checks) and `jv_parse_sized`, from the
//! vendored `jq-reader-oracle/vendor/jq-1.7.1/src/jv_parse.c`, `--seq`'s record separator included
//! (`JV_PARSE_SEQ`). It builds no values. It hands back the span of each top-level value's text in
//! the stream it was fed, for the crate's own value reader to decode, and each fault as jq words and
//! places it.
//!
//! **The streaming parser (#7987, step 9).** `JV_PARSE_STREAMING` is the same `jv_parser` with a
//! second token function: `jv_parse.c` switches `token`, `check_done`, `check_truncation` and
//! `is_top_num` between `parse_token` and `stream_token` (and their helpers) by its flags. Here the
//! switch is the parser's [`Tokens`] type: [`Values`] is the non-streaming path (`parse_token`,
//! its container stack, `parse_check_done`), [`Events`] the streaming one (`stream_token`, its path,
//! `last_seen` and pending `output`, `stream_check_done`, `stream_seq_check_truncation`,
//! `stream_is_top_num`). Everything else, `scan`, the mark, strings, literals, the fault path and
//! the end-of-input checks, is the one definition both share, as in C. An [`Events`] parser hands
//! back each `tostream` event jq's streaming parser returns (`[path, leaf]` or `[path]`), the path
//! read with [`JvParser::event_path`] and the leaf as the span of its text, and each fault with the
//! path it was raised at (what `--stream-errors` reports). jq 1.8.2's `stream_token` and
//! `stream_check_done` are the same code.
//!
//! Where it departs from that source, each departure is a recorded rule of ADR-0018's:
//!
//! - **A NUL outside a string is `Invalid character` at its own column (E2, #7966).** `classify`
//!   answers `INVALID` for it, as jq master's does (commit fbee8f4, jqlang/jq#3606); jq 1.7.1 read it
//!   into the bare token. A NUL inside a string is still the control-character error.
//! - **Numbers are the crate's one number grammar** (`parse_message::is_number_token`), whose NaN
//!   rule is `json::validate::jq_special_number`'s (#7522, ADR-0033 decision 2): a NaN with a
//!   payload is refused, as in jq 1.8.
//! - **A bare `n` never reads a stale `tokenbuf[1]` (#7525).** jq 1.7.1's `check_literal` reads
//!   `tokenbuf[1]` whatever `tokenpos` is; the check here is jq 1.8.2's `tokenpos > 1`.
//! - **`last_ch_was_ws` is kept under `--seq` only**, the only mode that reads it
//!   (`seq_check_truncation` and the end-of-input check are both behind `JV_PARSE_SEQ`; the
//!   streaming parser reads it nowhere).
//!
//! It is `no_std` with `alloc`, so that `fromjson`, `--argjson` and the CLI's reader model can share
//! it (ADR-0033 decision 4). Since step 5 the CLI's reader model runs it on the materializing route
//! of `read_inputs`, since step 6 on the default route, since step 7 on the windowed and lazy
//! routes, and since step 8 in its `--seq` mode on the windowed `--seq` routes, entered on each
//! route's triggers. Since step 9b its streaming parser is the one reader of every `--stream` and
//! `--stream-errors` route, with the CLI's [`PathSink`] building the events the program reads; so
//! that it reads every byte of a clean stream no slower than the reader it replaced, it reads a run
//! of a string's plain bytes, of white space and of a token's literal bytes at once, as `scan`
//! would one at a time.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::parse_message::{is_number_token, string_token_fault};

/// The UTF-8 byte-order mark `jv_parser_set_buf` skips at the front of the stream.
pub(crate) const UTF8_BOM: [u8; 3] = [0xEF, 0xBB, 0xBF];

/// `bom_strip_position` once the mark has been matched whole, or the first byte was no mark.
pub(crate) const BOM_DONE: u8 = 3;

/// `bom_strip_position` once a prefix of the mark was followed by another byte: every
/// `jv_parser_next` from then on is `Malformed BOM` (or, under `--seq`, a reset).
pub(crate) const BOM_MALFORMED: u8 = 0xff;

/// ASCII RS, the record separator of `--seq` (RFC 7464).
const ASCII_RS: u8 = 0x1e;

/// An entry of `p->stack`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Frame {
    /// `jv_array()`, and whether `jv_array_length` is non-zero.
    Array { has_element: bool },
    /// `jv_object()`, and whether `jv_object_length` is non-zero.
    Object { has_pair: bool },
    /// A key pushed by `:` and waiting for its value (a `JV_KIND_STRING` entry).
    Key,
}

/// The kind of the value in `p->next`, as far as the parser reads it: `:` asks for a string,
/// `--seq`'s truncation checks for a number, and the streaming parser's for `true`, `false` and
/// `null` too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    String,
    Number,
    /// `true`, `false` or `null`.
    Literal,
    /// A container (the non-streaming parser's `]` and `}`).
    Other,
}

/// `p->st`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum St {
    Normal,
    String,
    StringEscape,
    /// `JV_PARSER_WAITING_FOR_RS`: a `--seq` parser that waits for the next RS.
    WaitingForRs,
}

/// What `jv_parser_next` leaves of the parser at a sync point: between top-level values, with no
/// token, no container stack (or, streaming, no path) and no pending value or output (ADR-0033,
/// "Sync points and state"). There a parser is these few numbers, and [`JvParser::resume`] rebuilds
/// it from them, for either token function: the streaming parser's sync point holds the same
/// state, as captured from jq 1.7.1's own parser (#7987, step 9; `reader_model.rs`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ParserSync {
    /// `p->line`, 1-based.
    pub line: usize,
    /// `p->column`: bytes read on the line so far.
    pub column: usize,
    /// `p->bom_strip_position`: `0..=2` bytes of the mark matched, [`BOM_DONE`] or
    /// [`BOM_MALFORMED`].
    pub bom: u8,
    /// `p->st == JV_PARSER_WAITING_FOR_RS` (`--seq` only).
    pub waiting_for_rs: bool,
    /// `p->last_ch_was_ws` (`--seq` only).
    pub last_ch_was_ws: bool,
    /// `p->eof`: the parser has been given its last buffer and read it through.
    pub eof: bool,
}

impl ParserSync {
    /// `parser_init`: line 1, column 0, the mark not yet matched, and under `--seq` waiting for
    /// the first RS.
    pub(crate) const fn start(seq: bool) -> Self {
        Self {
            line: 1,
            column: 0,
            bom: 0,
            waiting_for_rs: seq,
            last_ch_was_ws: false,
            eof: false,
        }
    }
}

/// The bytes of one top-level value's text, as offsets in the stream the parser was fed (the
/// stripped byte-order mark and every thrown-away buffer counted).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Span {
    /// The value's first byte.
    pub start: usize,
    /// Just past its last byte.
    pub end: usize,
}

/// How a [`Fault`]'s message names its place, after `make_error`'s formats.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FaultPlace {
    /// `%s at line %d, column %d`.
    Byte,
    /// `--seq`: `%s at line %d, column %d (need RS to resync)`.
    Resync,
    /// `%s at EOF at line %d, column %d`.
    Eof,
    /// `Malformed BOM`, with no position. It is never a `--stream-errors` value: jq raises it as
    /// `jv_invalid_with_msg`, not through `make_error`.
    Bom,
}

/// A parse error, as `jv_parser_next` reports it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Fault {
    /// jq's words for it (`Unmatched ']'`), without the position.
    pub what: &'static str,
    /// How the message names the position.
    pub place: FaultPlace,
    /// `p->line` when it was raised.
    pub line: usize,
    /// `p->column` when it was raised.
    pub column: usize,
    /// The stream offset of the byte it was raised on; the end of the last buffer for a fault at
    /// the end of input, and the byte that broke the mark for `Malformed BOM`.
    pub offset: usize,
}

impl Fault {
    /// The message jq prints (`jq: parse error: <message>`) and `input` raises.
    pub(crate) fn message(&self) -> String {
        let Self {
            what, line, column, ..
        } = *self;
        match self.place {
            FaultPlace::Byte => format!("{what} at line {line}, column {column}"),
            FaultPlace::Resync => {
                format!("{what} at line {line}, column {column} (need RS to resync)")
            }
            FaultPlace::Eof => format!("{what} at EOF at line {line}, column {column}"),
            FaultPlace::Bom => String::from(what),
        }
    }
}

/// What one `jv_parser_next` call returns: `D` is a top-level value's [`Span`] for [`Values`], an
/// [`Event`] for [`Events`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Next<D = Span> {
    /// A top-level value, or a streaming event.
    Value(D),
    /// A parse error (`jv_invalid_with_msg`, or under `--stream-errors` the `[message, path]`
    /// value `make_error` builds, the path read with [`JvParser::event_path`]).
    Fault(Fault),
    /// A plain `jv_invalid()`: the buffer is read and more is needed, the input is over, or
    /// (`--seq`) an RS ended an empty record with bytes still in the buffer.
    None,
}

/// What `scan` returns when it raises nothing: go on, or hand back (`OK`), with or without a
/// value.
enum Scanned<D> {
    More,
    Done(Option<D>),
}

/// Whether [`JvParser::next`] reads runs of bytes at once: always, but in the test that holds the
/// runs to `scan`'s byte-at-a-time reading.
#[inline(always)]
fn runs_on() -> bool {
    #[cfg(test)]
    {
        !tests::RUNS_OFF.with(core::cell::Cell::get)
    }
    #[cfg(not(test))]
    {
        true
    }
}

/// Find the offset of the first byte in `bytes` that is `< 0x20` (control byte,
/// including `\n` and `ASCII_RS`), `b'"'`, or `b'\\'`, using 8-byte SWAR on
/// full `u64` chunks.
#[inline]
fn find_string_special(bytes: &[u8]) -> usize {
    const LO: u64 = 0x0101_0101_0101_0101;
    const HI: u64 = 0x8080_8080_8080_8080;
    const SPACE: u64 = 0x2020_2020_2020_2020;
    const QUOTE: u64 = 0x2222_2222_2222_2222;
    const SLASH: u64 = 0x5c5c_5c5c_5c5c_5c5c;

    let mut i = 0usize;
    while i + 8 <= bytes.len() {
        let w = u64::from_le_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
            bytes[i + 4],
            bytes[i + 5],
            bytes[i + 6],
            bytes[i + 7],
        ]);
        let lt20 = w.wrapping_sub(SPACE) & !w & HI;
        let q = w ^ QUOTE;
        let has_q = q.wrapping_sub(LO) & !q & HI;
        let s = w ^ SLASH;
        let has_s = s.wrapping_sub(LO) & !s & HI;
        let mask = lt20 | has_q | has_s;
        if mask != 0 {
            return i + (mask.trailing_zeros() as usize >> 3);
        }
        i += 8;
    }
    while i < bytes.len() {
        let b = bytes[i];
        if b < 0x20 || b == b'"' || b == b'\\' {
            return i;
        }
        i += 1;
    }
    bytes.len()
}

/// White space to `scan` (`classify`'s `WHITESPACE`).
#[inline(always)]
fn is_white(b: u8) -> bool {
    matches!(b, b' ' | b'\t' | b'\r' | b'\n')
}

/// A byte `scan` adds to a bare token (`classify`'s `LITERAL`): not white space, a structural byte, a
/// quote, a NUL (E2: `INVALID`) or, under `--seq`, the record separator `scan` reads first.
#[inline(always)]
fn is_literal(b: u8, seq: bool) -> bool {
    !(is_white(b)
        || matches!(b, b'[' | b',' | b']' | b'{' | b':' | b'}' | b'"' | 0)
        || (seq && b == ASCII_RS))
}

/// The token function of a [`JvParser`] and the state it keeps: what `jv_parse.c`'s `token`,
/// `check_done`, `check_truncation` and `is_top_num` macros switch on `JV_PARSE_STREAMING`.
pub(crate) trait Tokens: Default {
    /// What `check_done` hands back.
    type Done: Copy;
    /// `value`: the scalar of kind `kind` whose text is `span` goes in `p->next`; `raw` is its
    /// token (for a string, the bytes between its quotes).
    fn value(&mut self, kind: Kind, span: Span, raw: &[u8]) -> Result<(), &'static str>;
    /// `token`: a structural byte.
    fn token(&mut self, ch: u8, max_depth: usize) -> Result<(), &'static str>;
    /// `check_done`: what the byte just scanned completed. `value` is the span of the top-level
    /// value in progress (the non-streaming parser's).
    fn check_done(&mut self, value: Span) -> Option<Self::Done>;
    /// Whether `check_done` would hand back nothing now.
    fn quiet(&self) -> bool;
    /// What `jv_parser_next` hands back before it reads a byte: the streaming parser's pending
    /// output.
    fn pending(&mut self) -> Option<Self::Done>;
    /// Whether no container is open: `p->stackpos == 0`, or streaming `p->stacklen == 0`.
    fn is_empty(&self) -> bool;
    /// Whether the parser holds nothing between top-level values: no container, no pending value
    /// and, streaming, no pending output.
    fn holds_nothing(&self) -> bool;
    /// `check_truncation` (`--seq`'s RS), given `p->last_ch_was_ws` and whether a token is open.
    fn truncated(&self, last_ch_was_ws: bool, token_open: bool) -> bool;
    /// `is_top_num`.
    fn is_top_num(&self) -> bool;
    /// `parser_reset`'s share of the token function's state.
    fn reset(&mut self);
    /// The end-of-input branch's value: `p->next` (streaming, `[path, next]`), and whether it is a
    /// number (`--seq` checks a top-level number for truncation; a streaming value is an array).
    fn take_final(&mut self, value: Span) -> Option<(Self::Done, bool)>;
    /// `make_error` is about to report a fault: the streaming parser keeps the path it stands at,
    /// which `--stream-errors` reports with the message.
    fn note_fault(&mut self) {}
}

/// The non-streaming token function: `parse_token`, `p->stack` and `parse_check_done`.
#[derive(Default)]
pub(crate) struct Values {
    stack: Vec<Frame>,
    next: Option<Kind>,
}

impl Tokens for Values {
    type Done = Span;

    /// `value`: a finished value goes in `p->next`, which must be empty.
    fn value(&mut self, kind: Kind, _span: Span, _raw: &[u8]) -> Result<(), &'static str> {
        if self.next.is_some() {
            return Err("Expected separator between values");
        }
        self.next = Some(kind);
        Ok(())
    }

    /// `parse_token`.
    fn token(&mut self, ch: u8, max_depth: usize) -> Result<(), &'static str> {
        match ch {
            b'[' | b'{' => {
                if self.stack.len() >= max_depth {
                    return Err("Exceeds depth limit for parsing");
                }
                if self.next.is_some() {
                    return Err("Expected separator between values");
                }
                self.stack.push(if ch == b'[' {
                    Frame::Array { has_element: false }
                } else {
                    Frame::Object { has_pair: false }
                });
            }
            b':' => {
                let Some(next) = self.next else {
                    return Err("Expected string key before ':'");
                };
                if !matches!(self.stack.last(), Some(Frame::Object { .. })) {
                    return Err("':' not as part of an object");
                }
                if next != Kind::String {
                    return Err("Object keys must be strings");
                }
                self.stack.push(Frame::Key);
                self.next = None;
            }
            b',' => {
                if self.next.is_none() {
                    return Err("Expected value before ','");
                }
                match self.stack.last_mut() {
                    // `check_done` empties `p->next` at the top level, so this is jq's guard only.
                    None => return Err("',' not as part of an object or array"),
                    Some(Frame::Array { has_element }) => *has_element = true,
                    Some(Frame::Key) => {
                        self.stack.pop();
                        if let Some(Frame::Object { has_pair }) = self.stack.last_mut() {
                            *has_pair = true;
                        }
                    }
                    // this case hits on input like {"a", "b"}
                    Some(Frame::Object { .. }) => {
                        return Err("Objects must consist of key:value pairs");
                    }
                }
                self.next = None;
            }
            b']' => {
                let Some(&Frame::Array { has_element }) = self.stack.last() else {
                    return Err("Unmatched ']'");
                };
                if self.next.is_none() && has_element {
                    // this case hits on input like [1,2,3,]
                    return Err("Expected another array element");
                }
                self.stack.pop();
                self.next = Some(Kind::Other);
            }
            _ => {
                // `}`
                let Some(&top) = self.stack.last() else {
                    return Err("Unmatched '}'");
                };
                if self.next.is_some() {
                    if top != Frame::Key {
                        return Err("Objects must consist of key:value pairs");
                    }
                    self.stack.pop();
                } else {
                    match top {
                        Frame::Object { has_pair: true } => {
                            return Err("Expected another key-value pair");
                        }
                        Frame::Object { has_pair: false } => {}
                        _ => return Err("Unmatched '}'"),
                    }
                }
                self.stack.pop();
                self.next = Some(Kind::Other);
            }
        }
        Ok(())
    }

    /// `parse_check_done`: the finished top-level value, moved out of `p->next`.
    fn check_done(&mut self, value: Span) -> Option<Span> {
        if !self.stack.is_empty() || self.next.is_none() {
            return None;
        }
        self.next = None;
        Some(value)
    }

    fn pending(&mut self) -> Option<Span> {
        None
    }

    #[inline]
    fn quiet(&self) -> bool {
        !(self.stack.is_empty() && self.next.is_some())
    }

    fn is_empty(&self) -> bool {
        self.stack.is_empty()
    }

    fn holds_nothing(&self) -> bool {
        self.stack.is_empty() && self.next.is_none()
    }

    /// `seq_check_truncation`.
    fn truncated(&self, last_ch_was_ws: bool, token_open: bool) -> bool {
        !last_ch_was_ws && (!self.stack.is_empty() || token_open || self.next == Some(Kind::Number))
    }

    /// `parse_is_top_num`.
    fn is_top_num(&self) -> bool {
        self.stack.is_empty() && self.next == Some(Kind::Number)
    }

    fn reset(&mut self) {
        self.next = None;
        self.stack.clear();
    }

    fn take_final(&mut self, value: Span) -> Option<(Span, bool)> {
        self.next.take().map(|kind| (value, kind == Kind::Number))
    }
}

/// `p->last_seen`, the streaming parser's memory of the last structural step.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastSeen {
    None,
    OpenArray,
    OpenObject,
    Colon,
    Comma,
    Value,
}

/// The kind of the last element of the streaming parser's `p->path`, which is all `stream_token`
/// reads of it: `jv_get_kind` of `jv_array_get(p->path, p->stacklen - 1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Top {
    /// An array index (`JV_KIND_NUMBER`).
    Index,
    /// An object key (`JV_KIND_STRING`).
    Key,
    /// An object key not read yet (`JV_KIND_NULL`).
    Null,
}

/// Where the streaming parser keeps `p->path`, the scalar in `p->next` and the copy of the path an
/// event or a fault takes (#7987, step 9b). [`Events`] decides every step (`stream_token`,
/// `stream_check_done`, the faults); a sink only stores what each step says, as values of its own
/// kind: [`SegPath`] as offsets and bytes ([`JvParser::event_path`]), the CLI's `--stream` reader as
/// the values it hands the program, so that it builds each event once and the edges of the stream
/// have one decider.
pub(crate) trait PathSink: Default {
    /// `p->stacklen == 0`.
    fn is_empty(&self) -> bool;
    /// The kind of the path's last element.
    fn top(&self) -> Option<Top>;
    /// `[`: index 0 pushed.
    fn push_index(&mut self);
    /// `{`: a `null` key pushed, since it is not known yet.
    fn push_null(&mut self);
    /// `:`: the string in `p->next` becomes the last element, and `p->next` is emptied.
    fn set_key(&mut self);
    /// `,` in an array: the last index plus one.
    fn next_index(&mut self);
    /// `,` in an object: `null` again until the next key.
    fn set_null(&mut self);
    /// `]` or `}`: the last element dropped.
    fn pop(&mut self);
    /// `parser_reset`'s share: the path and `p->next` emptied. The last copy is kept: a fault's is
    /// read after the reset.
    fn clear(&mut self);
    /// `value`: the scalar of kind `kind` whose token is `raw` (for a string, the bytes between its
    /// quotes, escapes not decoded) goes in `p->next`.
    fn value(&mut self, kind: Kind, raw: &[u8]);
    /// `jv_copy(p->path)` into the event or fault being built, with `p->next` moved into the event
    /// as its leaf when `leaf`.
    fn snapshot(&mut self, leaf: bool);
}

/// An entry of [`SegPath`]'s `p->path`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Seg {
    /// An array index (`jv_number`).
    Index(usize),
    /// An object key, as the bytes between its quotes, at `start..end` of the path's key bytes.
    Key { start: usize, end: usize },
    /// An object key not read yet (`jv_null()`).
    Null,
}

/// One step of an event's path, as [`JvParser::event_path`] reads it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Step<'p> {
    /// An array index.
    Index(usize),
    /// An object key: the bytes between its quotes, escapes not decoded (the string jq checked
    /// with `found_string`).
    Key(&'p [u8]),
    /// `null`: the key of an object the parser has not read yet (a `--stream-errors` path).
    Null,
}

/// The default [`PathSink`]: the path as indices and key bytes, which [`JvParser::event_path`] reads,
/// and the token of the scalar in `p->next`, which [`JvParser::leaf_text`] reads.
#[derive(Default)]
pub(crate) struct SegPath {
    /// `p->path`, with the bytes of its keys.
    path: Vec<Seg>,
    keys: Vec<u8>,
    /// The token of `p->next` (for a string, the bytes between its quotes, which `:` makes a key).
    next_raw: Vec<u8>,
    /// The path of the last event or fault handed back (`jv_copy(p->path)` when it was built).
    out_path: Vec<Seg>,
    out_keys: Vec<u8>,
}

impl SegPath {
    /// `jv_array_set(p->path, p->stacklen - 1, seg)`.
    fn set_top(&mut self, seg: Seg) {
        if let Some(Seg::Key { start, .. }) = self.path.last() {
            self.keys.truncate(*start);
        }
        if let Some(top) = self.path.last_mut() {
            *top = seg;
        }
    }
}

impl PathSink for SegPath {
    fn is_empty(&self) -> bool {
        self.path.is_empty()
    }

    fn top(&self) -> Option<Top> {
        self.path.last().map(|seg| match seg {
            Seg::Index(_) => Top::Index,
            Seg::Key { .. } => Top::Key,
            Seg::Null => Top::Null,
        })
    }

    fn push_index(&mut self) {
        self.path.push(Seg::Index(0));
    }

    fn push_null(&mut self) {
        self.path.push(Seg::Null);
    }

    fn set_key(&mut self) {
        self.set_top(Seg::Null);
        let start = self.keys.len();
        self.keys.extend_from_slice(&self.next_raw);
        let end = self.keys.len();
        self.set_top(Seg::Key { start, end });
    }

    fn next_index(&mut self) {
        if let Some(Seg::Index(idx)) = self.path.last_mut() {
            *idx += 1;
        }
    }

    fn set_null(&mut self) {
        self.set_top(Seg::Null);
    }

    /// `jv_array_slice(p->path, 0, --(p->stacklen))`.
    fn pop(&mut self) {
        if let Some(Seg::Key { start, .. }) = self.path.pop() {
            self.keys.truncate(start);
        }
    }

    fn clear(&mut self) {
        self.path.clear();
        self.keys.clear();
    }

    fn value(&mut self, _kind: Kind, raw: &[u8]) {
        self.next_raw.clear();
        self.next_raw.extend_from_slice(raw);
    }

    fn snapshot(&mut self, _leaf: bool) {
        self.out_path.clear();
        self.out_path.extend_from_slice(&self.path);
        self.out_keys.clear();
        self.out_keys.extend_from_slice(&self.keys);
    }
}

/// The leaf of a streaming event: `[path, leaf]`. A scalar's text is also the parser's
/// [`JvParser::leaf_text`] when the event is handed back, for a route that no longer holds the
/// bytes its span names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Leaf {
    /// A string, as the span of its text in the stream, quotes included.
    String(Span),
    /// A number, `true`, `false` or `null`, as the span of its text in the stream.
    Scalar(Span),
    /// `[]`: an empty array is a leaf.
    EmptyArray,
    /// `{}`.
    EmptyObject,
}

/// One event of `jq --stream`: `[path, leaf]`, or `[path]` (the close of a container, after its
/// last element) when `leaf` is `None`. The path is the parser's [`JvParser::event_path`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Event {
    pub leaf: Option<Leaf>,
}

/// `p->output` while it holds an event: its leaf, and whether the close of the container comes
/// after it (`jv_array_length(p->output) > 2`, the `[path, value, true]` of a last element).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Output {
    leaf: Option<Leaf>,
    close: bool,
}

/// The streaming token function (`JV_PARSE_STREAMING`): `stream_token`, `p->last_seen`,
/// `p->output` and `stream_check_done`, with `p->path` and `p->next`'s value kept by the sink `P`
/// ([`PathSink`]). It has no depth limit, as in jq: only `parse_token` checks `MAX_PARSING_DEPTH`.
pub(crate) struct Events<P: PathSink = SegPath> {
    /// `p->path` and the value in `p->next`.
    sink: P,
    last_seen: LastSeen,
    /// `p->next`: its kind and its text.
    next: Option<Kind>,
    next_span: Span,
    output: Option<Output>,
}

impl<P: PathSink> Default for Events<P> {
    fn default() -> Self {
        Self {
            sink: P::default(),
            last_seen: LastSeen::None,
            next: None,
            next_span: Span { start: 0, end: 0 },
            output: None,
        }
    }
}

impl<P: PathSink> Events<P> {
    /// `p->output = ...` with the path as it stands, the value in `p->next` moved into it when
    /// `leaf` holds it.
    fn output(&mut self, leaf: Option<Leaf>, close: bool) {
        debug_assert!(self.output.is_none(), "an output is never overwritten");
        self.sink
            .snapshot(matches!(leaf, Some(Leaf::String(_) | Leaf::Scalar(_))));
        self.output = Some(Output { leaf, close });
    }

    /// The scalar in `p->next`, moved out as a leaf (the sink moves its value with the snapshot).
    fn take_next(&mut self) -> Option<Leaf> {
        self.next.take().map(|kind| match kind {
            Kind::String => Leaf::String(self.next_span),
            _ => Leaf::Scalar(self.next_span),
        })
    }

    /// `p->last_seen` once a value or a container's close is done with.
    fn after_value(&mut self) {
        self.last_seen = if self.sink.is_empty() {
            LastSeen::None
        } else {
            LastSeen::Value
        };
    }
}

impl<P: PathSink> Tokens for Events<P> {
    type Done = Event;

    /// `value`, streaming: a value right after another (`p->last_seen == JV_LAST_VALUE`) is
    /// refused too.
    fn value(&mut self, kind: Kind, span: Span, raw: &[u8]) -> Result<(), &'static str> {
        if self.next.is_some() || self.last_seen == LastSeen::Value {
            return Err("Expected separator between values");
        }
        self.after_value();
        self.next = Some(kind);
        self.next_span = span;
        self.sink.value(kind, raw);
        Ok(())
    }

    /// `stream_token`.
    fn token(&mut self, ch: u8, _max_depth: usize) -> Result<(), &'static str> {
        let top = self.sink.top();
        match ch {
            b'[' => {
                if self.next.is_some() {
                    return Err("Expected a separator between values");
                }
                if self.last_seen == LastSeen::OpenObject {
                    // Looks like {["foo"]}
                    return Err("Expected string key after '{', not '['");
                }
                if self.last_seen == LastSeen::Comma && top != Some(Top::Index) {
                    // Looks like {"x":"y",["foo"]}
                    return Err("Expected string key after ',' in object, not '['");
                }
                self.sink.push_index();
                self.last_seen = LastSeen::OpenArray;
            }
            b'{' => {
                if self.last_seen == LastSeen::Value {
                    return Err("Expected a separator between values");
                }
                if self.last_seen == LastSeen::OpenObject {
                    // Looks like {{"foo":"bar"}}
                    return Err("Expected string key after '{', not '{'");
                }
                if self.last_seen == LastSeen::Comma && top != Some(Top::Index) {
                    // Looks like {"x":"y",{"foo":"bar"}}
                    return Err("Expected string key after ',' in object, not '{'");
                }
                // Push object key: null, since we don't know it yet
                self.sink.push_null();
                self.last_seen = LastSeen::OpenObject;
            }
            b':' => {
                if matches!(top, None | Some(Top::Index)) {
                    return Err("':' not as part of an object");
                }
                if self.next.is_none() || self.last_seen == LastSeen::None {
                    return Err("Expected string key before ':'");
                }
                if self.next != Some(Kind::String) {
                    return Err("Object keys must be strings");
                }
                if self.last_seen != LastSeen::Value {
                    return Err("':' should follow a key");
                }
                self.last_seen = LastSeen::Colon;
                self.sink.set_key();
                self.next = None;
            }
            b',' => {
                if self.last_seen != LastSeen::Value {
                    return Err("Expected value before ','");
                }
                let Some(top) = top else {
                    return Err("',' not as part of an object or array");
                };
                if top == Top::Null {
                    // this case hits on input like {,}
                    // make sure to handle input like {"a", "b"} and {"a":, ...}
                    return Err("Objects must consist of key:value pairs");
                }
                if let Some(leaf) = self.take_next() {
                    self.output(Some(leaf), false);
                }
                if top == Top::Index {
                    self.sink.next_index();
                } else {
                    // ready for another key:value pair
                    self.sink.set_null();
                }
                self.last_seen = LastSeen::Comma;
            }
            b']' => {
                if top.is_none() {
                    return Err("Unmatched ']' at the top-level");
                }
                if self.last_seen == LastSeen::Comma {
                    return Err("Expected another array element");
                }
                if top != Some(Top::Index) {
                    return Err("Unmatched ']' in the middle of an object");
                }
                let opened = self.last_seen == LastSeen::OpenArray;
                if let Some(leaf) = self.take_next() {
                    self.output(Some(leaf), true);
                } else if !opened {
                    self.output(None, false);
                }
                self.sink.pop();
                self.next = None;
                if opened {
                    // Empty arrays are leaves
                    self.output(Some(Leaf::EmptyArray), false);
                }
                self.after_value();
            }
            _ => {
                // `}`
                if top.is_none() {
                    return Err("Unmatched '}' at the top-level");
                }
                if self.last_seen == LastSeen::Comma {
                    return Err("Expected another key:value pair");
                }
                if top == Some(Top::Index) {
                    return Err("Unmatched '}' in the middle of an array");
                }
                let opened = self.last_seen == LastSeen::OpenObject;
                if self.next.is_some() {
                    if top != Some(Top::Key) {
                        return Err("Objects must consist of key:value pairs");
                    }
                    let leaf = self.take_next();
                    self.output(leaf, true);
                } else {
                    // Perhaps {"a":[]}
                    match self.last_seen {
                        // Looks like {"a":}
                        LastSeen::Colon => return Err("Missing value in key:value pair"),
                        // Looks like {"a":0,}
                        LastSeen::Comma => return Err("Expected another key-value pair"),
                        LastSeen::OpenArray => {
                            return Err("Unmatched '}' in the middle of an array");
                        }
                        LastSeen::Value | LastSeen::OpenObject => {}
                        LastSeen::None => return Err("Unmatched '}'"),
                    }
                    if !opened {
                        self.output(None, false);
                    }
                }
                self.sink.pop();
                self.next = None;
                if opened {
                    self.output(Some(Leaf::EmptyObject), false);
                }
                self.after_value();
            }
        }
        Ok(())
    }

    /// `stream_check_done`.
    #[inline]
    fn check_done(&mut self, _value: Span) -> Option<Event> {
        if self.next.is_some() && self.sink.is_empty() {
            debug_assert!(self.output.is_none());
            self.sink.snapshot(true);
            return Some(Event {
                leaf: self.take_next(),
            });
        }
        let output = self.output.take()?;
        if output.close {
            // At end of an array or object, necessitating one more output by which to indicate
            // this
            self.output = Some(Output {
                leaf: None,
                close: false,
            });
        }
        Some(Event { leaf: output.leaf })
    }

    #[inline]
    fn pending(&mut self) -> Option<Event> {
        self.check_done(Span { start: 0, end: 0 })
    }

    #[inline]
    fn quiet(&self) -> bool {
        self.output.is_none() && !(self.next.is_some() && self.sink.is_empty())
    }

    fn is_empty(&self) -> bool {
        self.sink.is_empty()
    }

    fn holds_nothing(&self) -> bool {
        self.sink.is_empty() && self.next.is_none() && self.output.is_none()
    }

    /// `stream_seq_check_truncation`: it reads neither the whitespace flag nor the token.
    fn truncated(&self, _last_ch_was_ws: bool, _token_open: bool) -> bool {
        !self.sink.is_empty() || matches!(self.next, Some(Kind::Number | Kind::Literal))
    }

    /// `stream_is_top_num`.
    fn is_top_num(&self) -> bool {
        self.sink.is_empty() && self.next == Some(Kind::Number)
    }

    fn reset(&mut self) {
        self.sink.clear();
        self.last_seen = LastSeen::None;
        self.output = None;
        self.next = None;
    }

    fn take_final(&mut self, _value: Span) -> Option<(Event, bool)> {
        self.next.is_some().then(|| {
            // except in streaming mode we've got to make it [path,value]
            self.sink.snapshot(true);
            (
                Event {
                    leaf: self.take_next(),
                },
                false,
            )
        })
    }

    fn note_fault(&mut self) {
        self.sink.snapshot(false);
    }
}
/// `struct jv_parser`, with the token function `T`: [`Values`] (the default) or, under
/// `JV_PARSE_STREAMING`, [`Events`].
pub(crate) struct JvParser<'a, T: Tokens = Values> {
    /// `JV_PARSE_SEQ`.
    seq: bool,
    /// `MAX_PARSING_DEPTH`, from the caller: the reader model reads it from its profile.
    max_depth: usize,
    /// `curr_buf` (`None` is the C `0`), `curr_buf_pos` and `curr_buf_is_partial`.
    buf: Option<&'a [u8]>,
    pos: usize,
    partial: bool,
    /// The stream offset of `buf[0]`.
    buf_base: usize,
    /// The stream offset just past the last buffer given to [`set_buf`](Self::set_buf).
    fed: usize,
    eof: bool,
    bom: u8,
    /// The token function and its state.
    t: T,
    /// `tokenbuf[..tokenpos]`.
    token: Vec<u8>,
    line: usize,
    column: usize,
    st: St,
    last_ch_was_ws: bool,
    /// The stream offset of the first byte of the top-level value in progress.
    value_start: usize,
    /// The stream offset of the first byte of the scalar in progress (the streaming parser's leaf).
    scalar_start: usize,
    /// The stream offset just past the last byte that belonged to a token.
    token_end: usize,
}

impl<'a, T: Tokens> JvParser<'a, T> {
    /// `jv_parser_new`, at the front of a stream.
    pub(crate) fn new(seq: bool, max_depth: usize) -> Self {
        Self::resume(ParserSync::start(seq), seq, max_depth, 0)
    }

    /// A parser at a sync point: what `sync` saved, with the stream offset of the next byte it
    /// will be fed.
    pub(crate) fn resume(sync: ParserSync, seq: bool, max_depth: usize, offset: usize) -> Self {
        let ParserSync {
            line,
            column,
            bom,
            waiting_for_rs,
            last_ch_was_ws,
            eof,
        } = sync;
        Self {
            seq,
            max_depth,
            buf: None,
            pos: 0,
            partial: false,
            buf_base: offset,
            fed: offset,
            eof,
            bom,
            t: T::default(),
            token: Vec::new(),
            line,
            column,
            st: if waiting_for_rs {
                St::WaitingForRs
            } else {
                St::Normal
            },
            last_ch_was_ws,
            value_start: offset,
            scalar_start: offset,
            token_end: offset,
        }
    }

    /// The parser as [`ParserSync`], when it is between top-level values (no token, no stack or
    /// path, no pending value or output, outside a string); `None` otherwise. Whether its buffer
    /// is read through is the caller's to check ([`remaining`](Self::remaining)).
    pub(crate) fn sync(&self) -> Option<ParserSync> {
        let between = self.t.holds_nothing()
            && self.token.is_empty()
            && matches!(self.st, St::Normal | St::WaitingForRs);
        between.then_some(ParserSync {
            line: self.line,
            column: self.column,
            bom: self.bom,
            waiting_for_rs: self.st == St::WaitingForRs,
            last_ch_was_ws: self.last_ch_was_ws,
            eof: self.eof,
        })
    }

    /// `jv_parser_remaining`.
    pub(crate) fn remaining(&self) -> usize {
        self.buf.map_or(0, |buf| buf.len() - self.pos)
    }

    /// Whether the mark matcher is in its `Malformed BOM` state, which it never leaves.
    pub(crate) fn malformed_bom(&self) -> bool {
        self.bom == BOM_MALFORMED
    }

    /// The parser with its buffer let go, once it is read through: between two buffers it holds
    /// none of them, so the next can come from a source the last did not (#7987, step 7: a reader
    /// fed the windows a route holds, one read at a time, where its whole input is not in memory).
    /// Everything else, a value in progress included, goes on as it was. In C the buffer is the
    /// caller's too, and `jv_parser_set_buf` only ever replaces it once it is read through. A
    /// parser stuck on `Malformed BOM` reads nothing more of its buffer, so it lets go of it too.
    pub(crate) fn rebind<'b>(self) -> JvParser<'b, T> {
        debug_assert!(
            self.remaining() == 0 || self.malformed_bom(),
            "the buffer is read through"
        );
        JvParser {
            seq: self.seq,
            max_depth: self.max_depth,
            buf: None,
            pos: 0,
            partial: self.partial,
            buf_base: self.buf_base,
            fed: self.fed,
            eof: self.eof,
            bom: self.bom,
            t: self.t,
            token: self.token,
            line: self.line,
            column: self.column,
            st: self.st,
            last_ch_was_ws: self.last_ch_was_ws,
            value_start: self.value_start,
            scalar_start: self.scalar_start,
            token_end: self.token_end,
        }
    }

    /// `jv_parser_set_buf`: the next buffer of the stream. While the mark is not decided its bytes
    /// are matched one at a time across buffers, and a matched byte is skipped without being
    /// counted in `column`.
    pub(crate) fn set_buf(&mut self, buf: &'a [u8], is_partial: bool) {
        debug_assert!(self.remaining() == 0, "previous buffer not exhausted");
        let base = self.fed;
        self.fed += buf.len();
        let mut buf = buf;
        while !buf.is_empty() && usize::from(self.bom) < UTF8_BOM.len() {
            if buf[0] == UTF8_BOM[usize::from(self.bom)] {
                // matched a BOM character
                buf = &buf[1..];
                self.bom += 1;
            } else if self.bom == 0 {
                // no BOM in this document
                self.bom = BOM_DONE;
            } else {
                // malformed BOM (prefix present, rest missing)
                self.bom = BOM_MALFORMED;
            }
        }
        self.buf_base = self.fed - buf.len();
        debug_assert!(self.buf_base >= base);
        self.buf = Some(buf);
        self.pos = 0;
        self.partial = is_partial;
    }

    /// The rest of the buffer is not the last one (`curr_buf_is_partial`): what it leaves open
    /// waits for the next buffer instead of meeting the end of input. The reader model's
    /// `--seq` exception reads a last buffer on this way after a mark that breaks off (#8123),
    /// as jq 1.8.2, whose last buffer is the empty read after it, reads it.
    pub(crate) fn read_rest_as_partial(&mut self) {
        self.partial = true;
    }

    /// `parser_reset`: `line`, `column`, the buffer, `eof`, the mark and `last_ch_was_ws` are
    /// untouched.
    fn reset(&mut self) {
        self.t.reset();
        self.token.clear();
        self.st = St::Normal;
    }

    /// The span of the top-level value in progress (the non-streaming parser's value).
    fn value_span(&self) -> Span {
        Span {
            start: self.value_start,
            end: self.token_end,
        }
    }

    /// `found_string`: the finished string token's escapes and control bytes, by the crate's one
    /// definition of them ([`string_token_fault`]), then `value`. `end` is just past its closing
    /// quote.
    fn found_string(&mut self, end: usize) -> Result<(), &'static str> {
        if let Some(fault) = string_token_fault(&self.token) {
            return Err(fault);
        }
        let span = Span {
            start: self.scalar_start,
            end,
        };
        self.t.value(Kind::String, span, &self.token)?;
        self.token.clear();
        Ok(())
    }

    /// `check_literal`: `true`, `false` and `null` are compared whole; any other token is a
    /// number to decNumber's grammar ([`is_number_token`]).
    fn check_literal(&mut self) -> Result<(), &'static str> {
        if self.token.is_empty() {
            return Ok(());
        }
        let pattern: Option<&[u8]> = match self.token[0] {
            b't' => Some(b"true"),
            b'f' => Some(b"false"),
            // if it starts with 'n', it could be a literal "nan". jq 1.7.1 reads `tokenbuf[1]`
            // without checking `tokenpos`; 1.8.2's check is kept (#7525).
            b'n' if self.token.len() > 1 && self.token[1] == b'u' => Some(b"null"),
            _ => None,
        };
        let kind = match pattern {
            Some(pattern) if self.token != pattern => return Err("Invalid literal"),
            Some(_) => Kind::Literal,
            None if is_number_token(&self.token) => Kind::Number,
            None => return Err("Invalid numeric literal"),
        };
        let span = Span {
            start: self.scalar_start,
            end: self.token_end,
        };
        self.t.value(kind, span, &self.token)?;
        self.token.clear();
        Ok(())
    }

    /// Marks the first byte of a top-level value, and of a scalar.
    fn begin_value(&mut self, at: usize) {
        if self.token.is_empty() {
            self.scalar_start = at;
            if self.t.is_empty() {
                self.value_start = at;
            }
        }
    }

    /// `scan`: one byte, at stream offset `at`.
    fn scan(&mut self, ch: u8, at: usize) -> Result<Scanned<T::Done>, &'static str> {
        self.column += 1;
        if ch == b'\n' {
            self.line += 1;
            self.column = 0;
        }
        if self.seq && ch == ASCII_RS {
            if self
                .t
                .truncated(self.last_ch_was_ws, !self.token.is_empty())
            {
                if self.check_literal().is_ok() && self.t.is_top_num() {
                    return Err("Potentially truncated top-level numeric value");
                }
                return Err("Truncated value");
            }
            self.check_literal()?;
            if self.st == St::Normal {
                if let Some(done) = self.t.check_done(self.value_span()) {
                    return Ok(Scanned::Done(Some(done)));
                }
            }
            // shouldn't happen?
            self.reset();
            return Ok(Scanned::Done(None));
        }
        let mut answer = None;
        if self.seq {
            self.last_ch_was_ws = false;
        }
        if self.st == St::Normal {
            let whitespace = matches!(ch, b' ' | b'\t' | b'\r' | b'\n');
            let structure = matches!(ch, b'[' | b',' | b']' | b'{' | b':' | b'}');
            let quote = ch == b'"';
            // E2 (#7966): `classify` answers `INVALID` for a NUL, as jq master's does.
            let invalid = ch == 0;
            if whitespace && self.seq {
                self.last_ch_was_ws = true;
            }
            if whitespace || structure || quote || invalid {
                self.check_literal()?;
                // A value moved out here is lost if the token below raises: `1}` is only the
                // fault, `1 }` is `1` and then the fault.
                if let Some(done) = self.t.check_done(self.value_span()) {
                    answer = Some(done);
                }
            }
            if invalid {
                return Err(super::parse_message::INVALID_CHARACTER);
            }
            if structure {
                if matches!(ch, b'[' | b'{') && self.t.is_empty() && self.token.is_empty() {
                    self.value_start = at;
                }
                self.t.token(ch, self.max_depth)?;
                self.token_end = at + 1;
            } else if quote {
                self.begin_value(at);
                self.st = St::String;
                self.token_end = at + 1;
            } else if !whitespace {
                // `LITERAL`
                self.begin_value(at);
                self.token.push(ch);
                self.token_end = at + 1;
            }
            if let Some(done) = self.t.check_done(self.value_span()) {
                answer = Some(done);
            }
        } else if ch == b'"' && self.st == St::String {
            self.found_string(at + 1)?;
            self.st = St::Normal;
            self.token_end = at + 1;
            if let Some(done) = self.t.check_done(self.value_span()) {
                answer = Some(done);
            }
        } else {
            self.token.push(ch);
            self.st = if ch == b'\\' && self.st == St::String {
                St::StringEscape
            } else {
                St::String
            };
        }
        Ok(answer.map_or(Scanned::More, |done| Scanned::Done(Some(done))))
    }

    /// A fault raised at the parser's position now (`make_error`, which under `--stream-errors`
    /// copies the path it stands at).
    fn fault(&mut self, what: &'static str, place: FaultPlace, offset: usize) -> Fault {
        if place != FaultPlace::Bom {
            self.t.note_fault();
        }
        Fault {
            what,
            place,
            line: self.line,
            column: self.column,
            offset,
        }
    }

    /// `jv_parser_next`.
    pub(crate) fn next(&mut self) -> Next<T::Done> {
        if self.eof {
            return Next::None;
        }
        let Some(buf) = self.buf else {
            return Next::None; // Need a buffer
        };
        if self.bom == BOM_MALFORMED {
            if !self.seq {
                // Consumes nothing, so every later call answers this again.
                let offset = self.buf_base + self.pos;
                return Next::Fault(self.fault("Malformed BOM", FaultPlace::Bom, offset));
            }
            self.st = St::WaitingForRs;
            // `parser_reset` writes `JV_PARSER_NORMAL` straight back over the wait.
            self.reset();
        }
        if let Some(done) = self.t.pending() {
            return Next::Value(done);
        }
        let mut ch = 0u8;
        let mut at = 0usize;
        let mut msg: Option<Result<Option<T::Done>, &'static str>> = None;
        while msg.is_none() && self.pos < buf.len() {
            if self.st == St::Normal && runs_on() && self.t.quiet() {
                // What `scan` does to a run of white space with no token open, or of a token's
                // literal bytes, when `check_done` has nothing to hand back (it never has here: a
                // byte that left it something ended the loop): white space counts its columns and
                // lines and, under `--seq`, sets `last_ch_was_ws`; a literal byte counts a column,
                // goes in the token and clears the flag. Done for the run at once, so that only
                // the bytes `scan` treats apart (structure, quotes, the byte that ends a token, a
                // NUL, `--seq`'s RS) are scanned one at a time.
                let rest = &buf[self.pos..];
                let seq = self.seq;
                let first = rest[0];
                if is_white(first) && self.token.is_empty() {
                    let run = rest
                        .iter()
                        .position(|&b| !is_white(b))
                        .unwrap_or(rest.len());
                    let lines = &rest[..run];
                    match lines.iter().rposition(|&b| b == b'\n') {
                        Some(last) => {
                            self.line += lines.iter().filter(|&&b| b == b'\n').count();
                            self.column = run - last - 1;
                        }
                        None => self.column += run,
                    }
                    self.pos += run;
                    if seq {
                        self.last_ch_was_ws = true;
                    }
                    continue;
                }
                if is_literal(first, seq) {
                    let run = rest
                        .iter()
                        .position(|&b| !is_literal(b, seq))
                        .unwrap_or(rest.len());
                    let at = self.buf_base + self.pos;
                    // Zero-copy literal fast path inside a container when the delimiter is
                    // already present in `rest` (not split across buffers, not RS/NUL): validate
                    // and deliver `&rest[..run]` directly without copying into `self.token`.
                    if self.token.is_empty()
                        && !self.t.is_empty()
                        && run < rest.len()
                        && matches!(rest[run], b',' | b']' | b'}' | b' ' | b'\t' | b'\r' | b'\n')
                    {
                        let tok = &rest[..run];
                        let kind = match tok[0] {
                            b't' => (tok == b"true").then_some(Kind::Literal),
                            b'f' => (tok == b"false").then_some(Kind::Literal),
                            b'n' if tok.len() > 1 && tok[1] == b'u' => {
                                (tok == b"null").then_some(Kind::Literal)
                            }
                            _ => is_number_token(tok).then_some(Kind::Number),
                        };
                        if let Some(kind) = kind {
                            let span = Span {
                                start: at,
                                end: at + run,
                            };
                            if self.t.value(kind, span, tok).is_ok() {
                                self.scalar_start = at;
                                self.column += run;
                                self.pos += run;
                                self.token_end = at + run;
                                if seq {
                                    self.last_ch_was_ws = false;
                                }
                                continue;
                            }
                        }
                    }
                    self.begin_value(at);
                    self.token.extend_from_slice(&rest[..run]);
                    self.column += run;
                    self.pos += run;
                    self.token_end = at + run;
                    if seq {
                        self.last_ch_was_ws = false;
                    }
                    continue;
                }
            }
            if self.st == St::String && runs_on() {
                // Scan a run inside a string for the first control byte (< 0x20, which includes
                // `\n` and `ASCII_RS`), quote, or backslash using 8-byte SWAR.
                let rest = &buf[self.pos..];
                let seq = self.seq;
                let run = find_string_special(rest);
                if self.token.is_empty() && rest.get(run) == Some(&b'"') {
                    // Zero-copy fast path: the entire string lies in `rest[..run]` with no
                    // control byte (< 0x20) and no escape, so it already satisfies
                    // `string_token_fault` without copying into `self.token` or rescanning.
                    let close_at = self.buf_base + self.pos + run;
                    self.column += run + 1;
                    self.pos += run + 1;
                    if seq {
                        self.last_ch_was_ws = false;
                    }
                    let span = Span {
                        start: self.scalar_start,
                        end: close_at + 1,
                    };
                    match self.t.value(Kind::String, span, &rest[..run]) {
                        Ok(()) => {
                            self.st = St::Normal;
                            self.token_end = close_at + 1;
                            if let Some(done) = self.t.check_done(self.value_span()) {
                                msg = Some(Ok(Some(done)));
                            }
                        }
                        Err(what) => {
                            ch = b'"';
                            at = close_at;
                            msg = Some(Err(what));
                        }
                    }
                    continue;
                }
                if run > 0 {
                    self.column += run;
                    self.token.extend_from_slice(&rest[..run]);
                    self.pos += run;
                    if seq {
                        self.last_ch_was_ws = false;
                    }
                    continue;
                }
            }
            ch = buf[self.pos];
            at = self.buf_base + self.pos;
            self.pos += 1;
            if self.st == St::WaitingForRs {
                if ch == b'\n' {
                    self.line += 1;
                    self.column = 0;
                } else {
                    self.column += 1;
                }
                if ch == ASCII_RS {
                    self.st = St::Normal;
                }
                continue; // need to resync, wait for RS
            }
            match self.scan(ch, at) {
                Ok(Scanned::More) => {}
                Ok(Scanned::Done(value)) => msg = Some(Ok(value)),
                Err(what) => msg = Some(Err(what)),
            }
        }
        match msg {
            Some(Ok(value)) => value.map_or(Next::None, Next::Value),
            Some(Err(what)) => {
                if ch != ASCII_RS && self.seq {
                    // Skip to the next RS
                    self.st = St::WaitingForRs;
                    let fault = self.fault(what, FaultPlace::Resync, at);
                    // `parser_reset` undoes the wait, as in both releases.
                    self.reset();
                    return Next::Fault(fault);
                }
                let fault = self.fault(what, FaultPlace::Byte, at);
                self.reset();
                if !self.seq {
                    // We're not parsing a JSON text sequence; throw this buffer away.
                    self.buf = None;
                    self.pos = 0;
                } // Else ch must be RS; don't clear buf so we can start parsing again after this ch
                Next::Fault(fault)
            }
            None if self.partial => Next::None, // need another buffer
            None => self.at_eof(),
        }
    }

    /// `jv_parser_next`'s end-of-input branch.
    fn at_eof(&mut self) -> Next<T::Done> {
        self.eof = true;
        let end = self.fed;
        let fault = |parser: &mut Self, what| Next::Fault(parser.fault(what, FaultPlace::Eof, end));
        if self.st == St::WaitingForRs {
            return fault(self, "Unfinished abandoned text");
        }
        if self.st != St::Normal {
            let answer = fault(self, "Unfinished string");
            self.reset();
            self.st = St::WaitingForRs;
            return answer;
        }
        if let Err(what) = self.check_literal() {
            let answer = fault(self, what);
            self.reset();
            self.st = St::WaitingForRs;
            return answer;
        }
        if !self.t.is_empty() {
            let answer = fault(self, "Unfinished JSON term");
            self.reset();
            self.st = St::WaitingForRs;
            return answer;
        }
        // p->next is either invalid (nothing here, but no syntax error)
        // or valid (this is the value). either way it's the thing to return
        let value = self.value_span();
        match self.t.take_final(value) {
            Some((_, true)) if self.seq && !self.last_ch_was_ws => {
                fault(self, "Potentially truncated top-level numeric value")
            }
            Some((done, _)) => Next::Value(done),
            None => Next::None,
        }
    }
}

impl JvParser<'_, Events> {
    /// The text of the scalar leaf of the event [`next`](Self::next) last handed back: a
    /// number's or a literal's token, or the bytes between a string's quotes, escapes not decoded.
    pub(crate) fn leaf_text(&self) -> &[u8] {
        &self.t.sink.next_raw
    }

    /// The path of the event or fault [`next`](Self::next) last handed back: `[path, leaf]`'s
    /// path, or under `--stream-errors` the path a fault was raised at.
    pub(crate) fn event_path(&self) -> impl Iterator<Item = Step<'_>> + '_ {
        let sink = &self.t.sink;
        sink.out_path.iter().map(move |seg| match *seg {
            Seg::Index(idx) => Step::Index(idx),
            Seg::Key { start, end } => Step::Key(&sink.out_keys[start..end]),
            Seg::Null => Step::Null,
        })
    }
}

impl<P: PathSink> JvParser<'_, Events<P>> {
    /// The streaming parser's [`PathSink`]: what the event or fault [`next`](Self::next) last
    /// handed back holds, for its reader to take.
    pub(crate) fn sink_mut(&mut self) -> &mut P {
        &mut self.t.sink
    }

    /// Whether the close of a container is still pending after the event [`next`](Self::next)
    /// last handed back: it is the next call's, and its path is that event's.
    pub(crate) fn close_pending(&self) -> bool {
        self.t.output.is_some()
    }
}

/// `jv_parse_sized`'s verdict on `text` as one JSON text (`fromjson`'s): `None` when it is exactly
/// one value, else jq's message without the `(while parsing '...')` it appends.
pub(crate) fn jv_parse_sized_message(text: &[u8], max_depth: usize) -> Option<String> {
    let mut parser: JvParser<'_> = JvParser::new(false, max_depth);
    parser.set_buf(text, false);
    match parser.next() {
        Next::Value(_) => match parser.next() {
            // multiple JSON values, we only wanted one
            Next::Value(_) => Some(String::from("Unexpected extra JSON values")),
            // parser error after the first JSON value
            Next::Fault(fault) => Some(fault.message()),
            // a single valid JSON value
            Next::None => None,
        },
        Next::Fault(fault) => Some(fault.message()),
        Next::None => Some(String::from("Expected JSON value")),
    }
}
#[cfg(test)]
mod tests {
    std::thread_local! {
        /// [`super::runs_on`]'s answer is `false` on this thread while set.
        pub(super) static RUNS_OFF: core::cell::Cell<bool> = const { core::cell::Cell::new(false) };
    }
    use super::*;
    use crate::jq::parse_message::jq_parse_message;
    use crate::jq::{jq_stream_fault, jq_stream_fault_offset, JQ_MAX_PARSING_DEPTH};

    /// Every value and the first fault of `text` read as one stream, from `(line, column)` with
    /// the mark already decided, in `chunk`-byte buffers.
    fn stream(text: &[u8], line: usize, column: usize, chunk: usize) -> (Vec<Span>, Option<Fault>) {
        let sync = ParserSync {
            line,
            column,
            bom: BOM_DONE,
            ..ParserSync::start(false)
        };
        let mut parser: JvParser<'_> = JvParser::resume(sync, false, JQ_MAX_PARSING_DEPTH, 0);
        let pieces: Vec<&[u8]> = if text.is_empty() {
            vec![text]
        } else {
            text.chunks(chunk).collect()
        };
        let mut values = Vec::new();
        for (i, piece) in pieces.iter().enumerate() {
            parser.set_buf(piece, i + 1 < pieces.len());
            loop {
                match parser.next() {
                    Next::Value(span) => values.push(span),
                    Next::Fault(fault) => return (values, Some(fault)),
                    Next::None => break,
                }
            }
        }
        (values, None)
    }

    /// Every text [`jq_parse_message`]'s tests pin (`parse_message.rs`, #5309, #5804, #7966), read
    /// by both: the port and the imitation it is to replace word every fault alike.
    const ONE_TEXT_ROWS: &[&str] = &[
        "\u{fffd}",
        "\u{fffd}e",
        "\u{f000}",
        "\u{ffff}1",
        "\u{fec0}",
        "\u{e000}1",
        "1",
        "\u{feff}\u{feff}",
        "\0",
        "1\0",
        "12\u{0}3",
        "[1\0x,2]\n",
        "[1,\0 2]",
        "true\0",
        "{\"a\":1\0}",
        "{\"a\"\0:1}",
        "[1,\n2\0]",
        "1.5\0",
        "nan\0",
        "tr\0ue",
        "-\0",
        "[[1]1\0]",
        "1 2\0",
        "\"a\0b\"",
        "a,b",
        "a b",
        "a",
        "nul",
        "truee",
        "1 2",
        "true false",
        "[1,",
        "{",
        "[1,]",
        "{\"a\":1,}",
        "{\"a\" 1}",
        "[1 2]",
        "{\"a\":}",
        "}",
        "{]",
        "[1}",
        "1,2",
        "1:2",
        "\"abc",
        "\"a\\x\"",
        "a\n,b",
        "\u{feff}\u{feff}1",
        "",
        " ",
        " [1, {\"a\": \"b\"}] ",
        "null",
        "-Infinity",
        "nan",
        "\u{feff}[1]",
        "{}",
        ".5",
        "1.e5",
        "\"\\ud83d\\ude00\"",
        "[1[",
        "[1:",
        "{1:",
        "{\"a\",",
        "1 2[",
        "1e",
        "1e+",
        ".",
        "\"a\\n\\/\\u00e9\\ud83d\\ude00\" 1",
        "1e+5",
        "-1E-5",
        "\"\\ud800\"",
        "\"\\u12\"",
        "\"\\u12zz\"",
        "\"a\u{1}\"",
    ];

    /// The streams [`jq_stream_fault`]'s tests pin (#5555, #7966), as `(chunks, line, column)`.
    const STREAM_ROWS: &[(&[&str], usize, usize)] = &[
        (&[], 1, 0),
        (&[" \n"], 1, 0),
        (&["1 2 [3] {\"a\":4}\n"], 1, 0),
        (&["1 [2,"], 1, 0),
        (&["1\n2\n", "3\n{\"a\":1,}\n"], 1, 0),
        (&["[1,", "2]"], 1, 0),
        (&["}"], 3, 4),
        (&["ul\n"], 1, 0),
        (&["1 \0 2"], 1, 0),
        (&["1\n  \0"], 1, 0),
        (&["{\"a\":1} [2]"], 1, 0),
        (&["[1 2]"], 1, 0),
        (&["{\"a\" 1}\n"], 1, 0),
        (&["1\n2]"], 1, 0),
        (&["tru "], 1, 0),
        (&["]"], 7, 3),
    ];

    /// ADR-0033 step 3: the port agrees with `parse_message.rs`'s fault messages on every text its
    /// tests pin, one text at a time (`fromjson`) and as a stream.
    #[test]
    fn the_port_words_every_pinned_fault_as_parse_message_does_7987() {
        for text in ONE_TEXT_ROWS {
            assert_eq!(
                jv_parse_sized_message(text.as_bytes(), JQ_MAX_PARSING_DEPTH),
                jq_parse_message(text.as_bytes()),
                "{text:?}"
            );
        }
        for depth in [255, 256, 257] {
            for text in ["[".repeat(depth), "{\"a\":".repeat(depth.div_ceil(2))] {
                assert_eq!(
                    jv_parse_sized_message(text.as_bytes(), JQ_MAX_PARSING_DEPTH),
                    jq_parse_message(text.as_bytes()),
                    "{text:?}"
                );
            }
        }
        for &(chunks, line, column) in STREAM_ROWS {
            let text = chunks.concat();
            let want = jq_stream_fault(chunks.iter().map(|c| c.as_bytes()), line, column);
            for size in [1, 2, 7, 4096] {
                let (_, fault) = stream(text.as_bytes(), line, column, size);
                assert_eq!(fault.map(|f| f.message()), want, "{chunks:?} in {size}s");
            }
        }
        assert_eq!(jq_stream_fault_offset(b"[] \0"), Some(3));
        assert_eq!(stream(b"[] \0", 1, 0, 2).1.map(|f| f.offset), Some(3));
    }

    /// The span of each value is its text in the stream, a bare token ending before its
    /// delimiter, whatever the buffers it was fed in.
    #[test]
    fn each_value_is_handed_back_as_its_span_in_the_stream_7987() {
        let text = b" 12 \"a\\\"b\"[1,{\"k\":[]}]\ntrue{}\t-1.5e3 null";
        let want: Vec<&[u8]> = vec![
            b"12",
            b"\"a\\\"b\"",
            b"[1,{\"k\":[]}]",
            b"true",
            b"{}",
            b"-1.5e3",
            b"null",
        ];
        for size in 1..=text.len() {
            let (values, fault) = stream(text, 1, 0, size);
            assert_eq!(fault, None);
            let texts: Vec<&[u8]> = values.iter().map(|s| &text[s.start..s.end]).collect();
            assert_eq!(texts, want, "{size}");
        }
        // A whole mark is skipped and counted in the offsets, not in the column.
        let mut parser: JvParser<'_> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
        parser.set_buf(b"\xEF\xBB\xBF[7] x", false);
        assert_eq!(parser.next(), Next::Value(Span { start: 3, end: 6 }));
        let Next::Fault(fault) = parser.next() else {
            panic!("a fault");
        };
        assert_eq!(
            (fault.message(), fault.offset),
            (
                String::from("Invalid numeric literal at EOF at line 1, column 5"),
                8
            )
        );
    }

    /// The mark is matched a byte at a time across buffers; a prefix followed by another byte is
    /// `Malformed BOM` on every call, and under `--seq` a reset on every call instead.
    #[test]
    fn the_mark_is_matched_across_buffers_7987() {
        let mut parser: JvParser<'_> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
        for piece in [&b"\xEF"[..], b"\xBB", b"\xBF1 "] {
            parser.set_buf(piece, true);
            if piece.len() == 1 {
                assert_eq!(parser.next(), Next::None);
            }
        }
        assert_eq!(parser.next(), Next::Value(Span { start: 3, end: 4 }));
        let mut parser: JvParser<'_> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
        parser.set_buf(b"\xEF\xBB", true);
        assert_eq!(parser.next(), Next::None);
        parser.set_buf(b"1\n", false);
        for _ in 0..3 {
            let Next::Fault(fault) = parser.next() else {
                panic!("a fault");
            };
            assert_eq!(
                (fault.message(), fault.offset),
                (String::from("Malformed BOM"), 2)
            );
        }
        assert_eq!(parser.remaining(), 2);
        assert!(parser.malformed_bom());
        // `--seq`: the malformed mark resets the parser on every call and reading goes on; the RS
        // after the reset ends an empty record.
        let mut parser: JvParser<'_> = JvParser::new(true, JQ_MAX_PARSING_DEPTH);
        parser.set_buf(b"\xEF\xBB\x1e1 ", false);
        assert_eq!(parser.next(), Next::None);
        assert_eq!(parser.remaining(), 2);
        assert_eq!(parser.next(), Next::Value(Span { start: 3, end: 4 }));
    }

    /// `--seq`: the parser waits for the first RS, a fault not on an RS is `(need RS to resync)`
    /// and the reset after it undoes the wait, and an RS checks what it cuts.
    #[test]
    fn seq_reads_records_by_jv_parse_c_7987() {
        let read = |text: &[u8]| {
            let mut parser: JvParser<'_> = JvParser::new(true, JQ_MAX_PARSING_DEPTH);
            parser.set_buf(text, false);
            let mut out = Vec::new();
            loop {
                match parser.next() {
                    Next::Value(span) => {
                        out.push(String::from_utf8_lossy(&text[span.start..span.end]).into_owned());
                    }
                    Next::Fault(fault) => out.push(fault.message()),
                    Next::None if parser.remaining() > 0 => out.push(String::from("<empty>")),
                    Next::None => break,
                }
            }
            out
        };
        // An RS after a value and white space ends an empty record (`OK` with no value).
        assert_eq!(read(b"x\x1e1\n\x1e[2]\n"), ["1", "<empty>", "[2]"]);
        assert_eq!(
            read(b"\x1e} 5\n"),
            ["Unmatched '}' at line 1, column 2 (need RS to resync)", "5"]
        );
        assert_eq!(
            read(b"\x1e12\x1e3 "),
            [
                "Potentially truncated top-level numeric value at line 1, column 4",
                "3"
            ]
        );
        assert_eq!(
            read(b"\x1e[1\x1e2 "),
            ["Truncated value at line 1, column 4", "2"]
        );
        assert_eq!(read(b"\x1e1 \x1e\x1e2 "), ["1", "<empty>", "<empty>", "2"]);
        assert_eq!(
            read(b"\x1e12"),
            ["Potentially truncated top-level numeric value at EOF at line 1, column 3"]
        );
        assert_eq!(
            read(b"\x1e[1\0"),
            ["Invalid character at line 1, column 4 (need RS to resync)"]
        );
        assert_eq!(
            read(b"ab"),
            ["Unfinished abandoned text at EOF at line 1, column 2"]
        );
    }

    /// An [`Events`] parser's answers over `pieces` (each a buffer, the last one final), each
    /// event as `path=leaf` (`path` alone for a close) and each fault as its message `@path`.
    fn events(pieces: &[&[u8]]) -> Vec<String> {
        let stream: Vec<u8> = pieces.concat();
        let mut parser: JvParser<'_, Events> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
        let mut out = Vec::new();
        for (i, piece) in pieces.iter().enumerate() {
            parser.set_buf(piece, i + 1 < pieces.len());
            loop {
                let next = parser.next();
                let path: Vec<String> = parser
                    .event_path()
                    .map(|step| match step {
                        Step::Index(index) => format!("{index}"),
                        Step::Key(key) => format!("{:?}", String::from_utf8_lossy(key)),
                        Step::Null => String::from("null"),
                    })
                    .collect();
                let path = format!("[{}]", path.join(","));
                match next {
                    Next::Value(Event { leaf: None }) => out.push(path),
                    Next::Value(Event { leaf: Some(leaf) }) => {
                        let text = match leaf {
                            Leaf::String(span) | Leaf::Scalar(span) => {
                                String::from_utf8_lossy(&stream[span.start..span.end]).into_owned()
                            }
                            Leaf::EmptyArray => String::from("[]"),
                            Leaf::EmptyObject => String::from("{}"),
                        };
                        out.push(format!("{path}={text}"));
                    }
                    Next::Fault(fault) if fault.place == FaultPlace::Bom => {
                        out.push(fault.message());
                        return out;
                    }
                    Next::Fault(fault) => out.push(format!("{}@{path}", fault.message())),
                    Next::None => break,
                }
            }
        }
        out
    }

    /// #7987 step 9: `stream_token` hands back jq's `tostream` events, a leaf with its path and
    /// each container's close after its last element, with the leaf as its text in the stream.
    #[test]
    fn the_streaming_parser_hands_back_tostream_events_7987() {
        assert_eq!(
            events(&[b"[1,[2,3]] {\"a\":1}\n\"s\" [] {\"b\":{}}"]),
            [
                "[0]=1",
                "[1,0]=2",
                "[1,1]=3",
                "[1,1]",
                "[1]",
                "[\"a\"]=1",
                "[\"a\"]",
                "[]=\"s\"",
                "[]=[]",
                "[\"b\"]={}",
                "[\"b\"]",
            ]
        );
        // Keys keep their bytes as written; the caller decodes them.
        assert_eq!(
            events(&[b"{\"a\\\"b\":[true],\"c\":null}"]),
            [
                "[\"a\\\\\\\"b\",0]=true",
                "[\"a\\\\\\\"b\",0]",
                "[\"c\"]=null",
                "[\"c\"]"
            ]
        );
        // The same events whatever the buffers, a token or a key cut across them included.
        let text = b"{\"key\":[10,\"xy\",{\"k\":-2.5}],\"z\":[]} 7 \"s\"";
        let whole = events(&[text]);
        for size in 1..=text.len() {
            let pieces: Vec<&[u8]> = text.chunks(size).collect();
            assert_eq!(events(&pieces), whole, "{size}");
        }
    }

    /// The close of a container whose last element is a scalar comes a call later (`p->output`
    /// keeps `[path]`): the parser holds it, so it is not at a sync point until it is handed back.
    #[test]
    fn a_closing_event_is_pending_until_the_next_call_7987() {
        let mut parser: JvParser<'_, Events> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
        parser.set_buf(b"[1]", true);
        assert!(matches!(
            parser.next(),
            Next::Value(Event { leaf: Some(_) })
        ));
        assert_eq!(parser.remaining(), 0);
        assert_eq!(parser.sync(), None, "the close is pending");
        parser.set_buf(b"\n", false);
        assert_eq!(parser.next(), Next::Value(Event { leaf: None }));
        assert!(parser.event_path().eq([Step::Index(0)]));
        assert_eq!(parser.next(), Next::None);
        assert!(parser.sync().is_some());
        // An empty container and a container closed after a container leave nothing pending.
        for text in [&b"[]"[..], b"[[1]]", b"{\"a\":{}}"] {
            let mut parser: JvParser<'_, Events> = JvParser::new(false, JQ_MAX_PARSING_DEPTH);
            parser.set_buf(text, true);
            while !matches!(parser.next(), Next::None) {}
            assert!(parser.sync().is_some(), "{text:?}");
        }
    }

    /// A fault keeps the path it was raised at (what `--stream-errors` reports), with `null` for
    /// a key not read yet, and the rest of the buffer is thrown away; `stream_token` has no depth
    /// limit and its own words for the faults `parse_token` words otherwise.
    #[test]
    fn a_streaming_fault_names_its_path_7987() {
        assert_eq!(
            events(&[
                b"[1,{\"a\":2,\"b\":}\n",
                b"[3,[4 5]]\n",
                b"{\"x\",}\n",
                b"]"
            ]),
            [
                "[0]=1",
                "[1,\"a\"]=2",
                // Captured from jq 1.7.1 (`--stream-errors`): the newline of a line whose rest
                // is thrown away is never counted, so the line stays 1.
                "Missing value in key:value pair at line 1, column 15@[1,\"b\"]",
                "[0]=3",
                "Expected separator between values at line 1, column 23@[1,0]",
                "Objects must consist of key:value pairs at line 1, column 28@[null]",
                "Unmatched ']' at the top-level at line 1, column 29@[]",
            ]
        );
        let deep = [&b"["[..]].repeat(300).concat();
        let closes = [&b"]"[..]].repeat(300).concat();
        let got = events(&[&deep, &closes]);
        assert_eq!(got.len(), 300, "an empty array leaf and a close per level");
        assert!(got[0].ends_with("=[]"));
        assert_eq!(
            events(&[b"\xef1"]),
            ["Malformed BOM"],
            "the mark breaks off as in the plain parser"
        );
        assert_eq!(
            events(&[b"[1}"]),
            ["Unmatched '}' in the middle of an array at line 1, column 3@[0]"]
        );
    }

    /// Every answer of a parser of either token function, under `--seq` or not, over `pieces` (each
    /// a buffer, the last one final): values with their spans or events with their paths, faults with
    /// their positions, and the parser's state when it is read through.
    fn transcript<T: Tokens>(
        pieces: &[&[u8]],
        seq: bool,
        path: impl Fn(&JvParser<'_, T>) -> String,
    ) -> Vec<String>
    where
        T::Done: core::fmt::Debug,
    {
        let mut parser: JvParser<'_, T> = JvParser::new(seq, JQ_MAX_PARSING_DEPTH);
        let mut out = Vec::new();
        for (i, piece) in pieces.iter().enumerate() {
            parser.set_buf(piece, i + 1 < pieces.len());
            loop {
                match parser.next() {
                    Next::Value(done) => out.push(format!("{done:?} {}", path(&parser))),
                    Next::Fault(fault) if fault.place == FaultPlace::Bom && !seq => {
                        out.push(fault.message());
                        return out;
                    }
                    Next::Fault(fault) => {
                        out.push(format!("{fault:?} {} {}", fault.message(), path(&parser)));
                    }
                    Next::None if parser.remaining() == 0 => break,
                    // `--seq`: an RS that ended an empty record, with bytes left.
                    Next::None => out.push(String::from("none")),
                }
                if out.len() > 2000 {
                    return out;
                }
            }
            out.push(format!("@{} {:?}", parser.remaining(), parser.sync()));
        }
        out
    }

    /// #7987 step 9b: the runs `next` reads at once (a string's plain bytes, white space, a token's
    /// literal bytes) give what `scan` gives one byte at a time, for both token functions, with and
    /// without `--seq`, whatever the buffers: every answer, its span, its path, its position, and
    /// the parser's state at the end of each buffer.
    #[test]
    fn the_runs_read_at_once_are_what_scan_reads_7987() {
        const PIECES: &[&[u8]] = &[
            b" ",
            b"   ",
            b"\n",
            b"\t\r\n  ",
            b"1",
            b"-2.5e3",
            b"12345",
            b"true",
            b"nul",
            b"null",
            b"tru",
            b"\"",
            b"\"abc\"",
            b"\"a\\\"b\"",
            b"\"\\u00e9x\"",
            b"\"line\nbreak\"",
            b"\"\x1e\"",
            b"\x1e",
            b"\0",
            b"\"a\0b\"",
            b"[",
            b"]",
            b"{",
            b"}",
            b":",
            b",",
            b"\"k\":",
            b"[1,2]",
            b"{\"a\":1}",
            b"\xef\xbb\xbf",
            b"\xef",
            b"\xff",
            b"nan",
            b"1e",
            b"x",
            b"\"\xc3(\"",
            b"[[]]",
            b"{}",
            b"[]",
        ];
        let mut state = 0x9e37_79b9_7f4a_7c15_u64;
        let mut next = |n: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state % n as u64) as usize
        };
        let event_path = |parser: &JvParser<'_, Events>| -> String {
            format!(
                "{:?} {:?}",
                parser.event_path().collect::<Vec<_>>(),
                parser.leaf_text()
            )
        };
        let mut compared = 0;
        for _ in 0..1500 {
            let mut text = Vec::new();
            for _ in 0..=next(14) {
                text.extend_from_slice(PIECES[next(PIECES.len())]);
            }
            let cuts: Vec<Vec<&[u8]>> = vec![
                vec![&text[..]],
                text.chunks(1).collect(),
                text.chunks(next(7) + 2).collect(),
            ];
            for seq in [false, true] {
                let values =
                    |pieces: &[&[u8]]| transcript::<Values>(pieces, seq, |_| String::new());
                let events = |pieces: &[&[u8]]| transcript::<Events>(pieces, seq, event_path);
                for pieces in &cuts {
                    let (runs_v, runs_e) = (values(pieces), events(pieces));
                    RUNS_OFF.with(|off| off.set(true));
                    let (bytes_v, bytes_e) = (values(pieces), events(pieces));
                    RUNS_OFF.with(|off| off.set(false));
                    let shown = String::from_utf8_lossy(&text);
                    assert_eq!(runs_v, bytes_v, "{shown:?} seq={seq} values");
                    assert_eq!(runs_e, bytes_e, "{shown:?} seq={seq} events");
                    compared += 1;
                }
            }
        }
        assert_eq!(compared, 1500 * 2 * 3);
    }

    #[test]
    fn find_string_special_matches_scalar_all_bytes_and_lanes() {
        let naive = |bytes: &[u8]| -> usize {
            bytes
                .iter()
                .position(|&b| b < 0x20 || b == b'"' || b == b'\\')
                .unwrap_or(bytes.len())
        };
        for len in 0..=24 {
            let plain = vec![b'a'; len];
            assert_eq!(find_string_special(&plain), len);
            let high = vec![0x80u8; len];
            assert_eq!(find_string_special(&high), len);
            let high_ff = vec![0xffu8; len];
            assert_eq!(find_string_special(&high_ff), len);
        }
        // Exhaustively test every byte value 0..=255 at every lane position 0..17
        // with both ASCII and high-bit surrounding bytes to verify borrow isolation.
        for fill in [b'a', 0x20u8, 0x7fu8, 0x80u8, 0xffu8] {
            for pos in 0..17 {
                for byte in 0u8..=255 {
                    let mut buf = vec![fill; 20];
                    buf[pos] = byte;
                    assert_eq!(
                        find_string_special(&buf),
                        naive(&buf),
                        "fill=0x{fill:02x} pos={pos} byte=0x{byte:02x}"
                    );
                }
            }
        }
    }
}
