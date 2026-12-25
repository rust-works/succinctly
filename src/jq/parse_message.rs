//! The message jq's JSON parser gives for text it refuses (#5309).
//!
//! `fromjson` and `tonumber` hand their string to `jv_parse`, which is the push parser in jq's
//! `jv_parse.c`, and the diagnostic it returns is a property of *that* parser: it reports the
//! first fault it meets, in the order it meets them, with the line and column it had reached.
//! `Invalid numeric literal at EOF at line 1, column 3` for `a,b` is wrong twice over: jq stops
//! at the `,` (`Invalid numeric literal at line 1, column 2`), and `[1,` is `Unfinished JSON term`
//! while `1 2` is `Unexpected extra JSON values`.
//!
//! This is a port of that machine's *error behaviour* only: it tracks the kinds jq tracks (an
//! array or object frame and whether it has an element, a pending key, whether a value is
//! waiting) and nothing about the values themselves. Whether a text parses at all is still the
//! validator's call; this runs on the refusal path to name the fault, and answers `None` for a
//! text it reads as valid so the caller can fall back to its older wording.
//!
//! Captured live against jq 1.7.1 and held to it by a differential run over ~430k strings:
//! every string of up to six characters over a structural alphabet, and 120k random strings
//! drawn from a pool of numbers, literals, escapes, newlines and truncated tokens.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

/// jq's `MAX_PARSING_DEPTH`: the stack of containers and pending keys.
///
/// An array holds one entry and an object two once its key is read, and a `[` or `{` is refused
/// when the stack already holds this many, so 256 nested arrays parse and 129 nested objects do
/// not. The one definition behind every route that applies jq's limit (#5497).
pub const JQ_MAX_PARSING_DEPTH: usize = 256;

/// The fault [`Parser::open`] stops on at [`JQ_MAX_PARSING_DEPTH`].
const DEPTH_FAULT: &str = "Exceeds depth limit for parsing";

/// The fault for a NUL byte outside a string (#7966, ADR-0018's #7963 amendment E2).
///
/// jq 1.7.1 and 1.8.2 read such a NUL into the bare token it is in, and their number parser,
/// which reads the token as a C string, ends the number there. jq master (unreleased; commit
/// fbee8f4, jqlang/jq#3606) has `classify` answer `INVALID` for it: the token pending before it is
/// checked first (so `tr`, NUL is `Invalid literal`), a value it completes is dropped, and the
/// fault is `Invalid character` at the NUL's own column (`1`, NUL is column 2). The wording and
/// the column were captured from a build of master's `jv_parse.c`.
pub const INVALID_CHARACTER: &str = "Invalid character";

/// The UTF-8 byte-order mark jq's parser skips at the front of its text.
const UTF8_BOM: &[u8] = b"\xEF\xBB\xBF";

/// What stopped the parse: a diagnostic of the parser's own, or the second top-level value.
enum Stop {
    Fault(&'static str),
    ExtraValues,
}

/// A frame on jq's parse stack.
enum Frame {
    /// `[`, and whether an element has been appended.
    Array { has_element: bool },
    /// `{`, and whether a pair has been stored.
    Object { has_pair: bool },
    /// A key waiting for its value (`{"a":`).
    Key,
}

/// The kind of the value waiting in jq's `next` slot. Only a string matters, to `:`.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Pending {
    String,
    Other,
}

struct Parser {
    line: usize,
    column: usize,
    /// 0 = outside a string, 1 = inside, 2 = after a backslash.
    string_state: u8,
    token: Vec<u8>,
    stack: Vec<Frame>,
    next: Option<Pending>,
    /// Top-level values handed back so far; the second is `Unexpected extra JSON values`.
    emitted: usize,
    /// The stack size at which a `[` or `{` is refused: [`JQ_MAX_PARSING_DEPTH`], or one more
    /// under a wrapper jq never parsed ([`InputSource::Slurped`]).
    limit: usize,
    /// Whether a second top-level value is fine: jq's input stream, not `fromjson`'s one text.
    multi: bool,
}

/// jq's decNumber reader: an optionally signed decimal with an optional exponent, or
/// `inf`/`infinity`/`nan`/`snan` in any case (`nan` and `snan` with a zero payload only: jq 1.8
/// refuses a payload, #7522). The reader model's parser ([`super::jv_parse`]) reads its numbers by
/// this one definition too.
pub(super) fn is_number_token(token: &[u8]) -> bool {
    // A run of digits, the commonest token, is a number and no special word.
    if !token.is_empty() && token.iter().all(u8::is_ascii_digit) {
        return true;
    }
    // The word grammar is one definition (#2877, #7522): the readers and this message must agree.
    if crate::json::validate::jq_special_number(token).is_some() {
        return true;
    }
    let body = match token.first() {
        Some(b'+' | b'-') => &token[1..],
        _ => token,
    };
    let digits = |from: usize| {
        body[from..]
            .iter()
            .take_while(|b| b.is_ascii_digit())
            .count()
    };
    let mut at = 0;
    let whole = digits(at);
    at += whole;
    let mut fraction = 0;
    if body.get(at) == Some(&b'.') {
        at += 1;
        fraction = digits(at);
        at += fraction;
    }
    if whole == 0 && fraction == 0 {
        return false;
    }
    // The exponent's letter in either case, as decNumber reads it.
    if matches!(body.get(at), Some(b'e' | b'E')) {
        at += 1;
        if matches!(body.get(at), Some(b'+' | b'-')) {
            at += 1;
        }
        let exponent = digits(at);
        if exponent == 0 {
            return false;
        }
        at += exponent;
    }
    at == body.len()
}

/// `check_literal`'s refusal of a finished bare token, or the pending kind it yields.
fn literal(token: &[u8]) -> Result<Pending, Stop> {
    let expected: Option<&[u8]> = match token.first() {
        Some(b't') => Some(b"true"),
        Some(b'f') => Some(b"false"),
        Some(b'n') if token.get(1) == Some(&b'u') => Some(b"null"),
        _ => None,
    };
    match expected {
        Some(word) if token == word => Ok(Pending::Other),
        Some(_) => Err(Stop::Fault("Invalid literal")),
        // A bare token holds no NUL: the NUL is a fault of its own (#7966, [`INVALID_CHARACTER`]).
        None if is_number_token(token) => Ok(Pending::Other),
        None => Err(Stop::Fault("Invalid numeric literal")),
    }
}

fn hex4(digits: &[u8]) -> Option<u32> {
    if digits.len() < 4 || !digits[..4].iter().all(u8::is_ascii_hexdigit) {
        return None;
    }
    u32::from_str_radix(core::str::from_utf8(&digits[..4]).ok()?, 16).ok()
}

/// [`check_string`]'s refusal of a finished string token, in jq's words, or `None` when jq accepts
/// it: the one definition of `found_string`'s checks, which the reader model's parser
/// ([`super::jv_parse`]) shares.
pub(super) fn string_token_fault(token: &[u8]) -> Option<&'static str> {
    match check_string(token) {
        Err(Stop::Fault(fault)) => Some(fault),
        _ => None,
    }
}

/// `found_string`'s checks on a finished string token (escapes, surrogate pairs, controls).
fn check_string(token: &[u8]) -> Result<(), Stop> {
    // The bytes before the first backslash or control byte pass: found at once, as most strings
    // have neither (#7987: the streaming reader checks every string it reads here).
    let Some(mut at) = token.iter().position(|&byte| byte == b'\\' || byte < 0x20) else {
        return Ok(());
    };
    while at < token.len() {
        let byte = token[at];
        at += 1;
        if byte != b'\\' {
            if byte < 0x20 {
                return Err(Stop::Fault(
                    "Invalid string: control characters from U+0000 through U+001F must be escaped",
                ));
            }
            continue;
        }
        at = check_escape(token, at)?;
    }
    Ok(())
}

/// [`check_string`]'s check of the escape whose backslash is just before `token[at]`: where the
/// escape ends, or jq's fault. The one definition of which escapes jq's parser accepts, for the
/// parser and for [`jq_refused_escape_offset`] (#7758).
fn check_escape(token: &[u8], mut at: usize) -> Result<usize, Stop> {
    let Some(&escape) = token.get(at) else {
        return Err(Stop::Fault("Expected escape character at end of string"));
        // patchcov: coverage tolerate-line reason="unreachable: a backslash puts the scanner in its escape state, which cannot close the string, so a finished token never ends on one (jq keeps the check as a guard)"
    };
    at += 1;
    match escape {
        b'\\' | b'"' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => {}
        b'u' => {
            if at + 4 > token.len() {
                return Err(Stop::Fault("Invalid \\uXXXX escape"));
            }
            let Some(code) = hex4(&token[at..]) else {
                return Err(Stop::Fault("Invalid characters in \\uXXXX escape"));
            };
            at += 4;
            if (0xD800..=0xDBFF).contains(&code) {
                const PAIR: Stop = Stop::Fault("Invalid \\uXXXX\\uXXXX surrogate pair escape");
                if at + 6 > token.len() || token[at] != b'\\' || token[at + 1] != b'u' {
                    return Err(PAIR);
                }
                match hex4(&token[at + 2..]) {
                    Some(low) if (0xDC00..=0xDFFF).contains(&low) => at += 6,
                    _ => return Err(PAIR),
                }
            }
        }
        _ => return Err(Stop::Fault("Invalid escape")),
    }
    Ok(at)
}

/// The byte of `text` at which the first escape jq's parser refuses starts (its backslash), or
/// `None` when it refuses none (#7758): an unknown escape, a short or non-hex `\u`, and a high
/// surrogate with no low one after it. A lone low surrogate is accepted, as jq reads it as U+FFFD.
///
/// For a route whose own check accepts a document jq refuses for an escape alone: serde's
/// `IgnoredAny` reads a `\u` escape without looking at the code it names, and a key that does
/// not decode falls back to its source span (#1642), so neither raises. The text is the documents
/// of a stream as a whole; a backslash is only ever in a string there, and the escapes are read
/// from each string's first one on, so an escaped backslash is never read as the start of one.
/// Escapes at the very end of the text are left to the route's own handling of an unfinished
/// string.
///
/// An escape jq accepts is passed over without the parser model: a one-character escape, and a
/// `\u` of four hex digits that is not a high surrogate; only the rest ([`check_escape`])
/// decide. The backslashes are found eight bytes at a time.
#[doc(hidden)]
pub fn jq_refused_escape_offset(text: &[u8]) -> Option<usize> {
    if !crate::util::simd::escape::contains_byte(text, b'\\') {
        return None;
    }
    let mut from = 0;
    while let Some(found) = find_backslash(&text[from..]) {
        let backslash = from + found;
        let escape = *text.get(backslash + 1)?;
        from = match escape {
            b'\\' | b'"' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => backslash + 2,
            b'u' if text.get(backslash + 2..backslash + 6).is_some_and(|hex| {
                hex.iter().all(u8::is_ascii_hexdigit) && !is_high_surrogate(hex)
            }) =>
            {
                backslash + 6
            }
            _ => match check_escape(text, backslash + 1) {
                Ok(end) => end,
                Err(_) => return Some(backslash),
            },
        };
    }
    None
}

/// Whether four hex digits name a high surrogate (U+D800..U+DBFF).
fn is_high_surrogate(hex: &[u8]) -> bool {
    matches!(hex[0], b'd' | b'D') && matches!(hex[1], b'8' | b'9' | b'a' | b'b' | b'A' | b'B')
}

/// The offset of the first backslash of `hay`, read a word of eight bytes at a time: a byte that is
/// a backslash is a zero byte of the word XORed with backslashes, and the lowest byte the zero-byte
/// test flags is always a true zero.
fn find_backslash(hay: &[u8]) -> Option<usize> {
    const ONES: u64 = u64::from_le_bytes([1; 8]);
    const HIGHS: u64 = u64::from_le_bytes([0x80; 8]);
    const BACKSLASHES: u64 = u64::from_le_bytes([b'\\'; 8]);
    let mut at = 0;
    while let Some(word) = hay.get(at..at + 8) {
        let word = u64::from_le_bytes([
            word[0], word[1], word[2], word[3], word[4], word[5], word[6], word[7],
        ]) ^ BACKSLASHES;
        let zeros = word.wrapping_sub(ONES) & !word & HIGHS;
        if zeros != 0 {
            return Some(at + (zeros.trailing_zeros() / 8) as usize);
        }
        at += 8;
    }
    hay[at..]
        .iter()
        .position(|&byte| byte == b'\\')
        .map(|found| at + found)
}

impl Parser {
    /// A parser whose first byte is at `line` (1-based) and just after `column` bytes of it, as
    /// jq's own counters stand there.
    fn new(line: usize, column: usize, limit: usize) -> Self {
        Self {
            limit,
            line,
            column,
            string_state: 0,
            token: Vec::new(),
            stack: Vec::new(),
            next: None,
            emitted: 0,
            multi: false,
        }
    }

    /// `value`: a finished value goes in the `next` slot, which must be empty.
    fn value(&mut self, kind: Pending) -> Result<(), Stop> {
        if self.next.is_some() {
            return Err(Stop::Fault("Expected separator between values"));
        }
        self.next = Some(kind);
        Ok(())
    }

    fn check_literal(&mut self) -> Result<(), Stop> {
        if self.token.is_empty() {
            return Ok(());
        }
        let kind = literal(&self.token)?;
        self.value(kind)?;
        self.token.clear();
        Ok(())
    }

    /// A top-level value is complete once the stack is empty and `next` is full.
    fn complete(&self) -> bool {
        self.stack.is_empty() && self.next.is_some()
    }

    /// Hand the completed value back to the caller; the second one ends the parse.
    fn emit(&mut self) -> Result<(), Stop> {
        self.emitted += 1;
        if self.emitted == 2 && !self.multi {
            return Err(Stop::ExtraValues);
        }
        Ok(())
    }

    fn open(&mut self, frame: Frame) -> Result<(), Stop> {
        if self.stack.len() >= self.limit {
            return Err(Stop::Fault(DEPTH_FAULT));
        }
        if self.next.is_some() {
            return Err(Stop::Fault("Expected separator between values"));
        }
        self.stack.push(frame);
        Ok(())
    }

    fn token(&mut self, ch: u8) -> Result<(), Stop> {
        match ch {
            b'[' => self.open(Frame::Array { has_element: false })?,
            b'{' => self.open(Frame::Object { has_pair: false })?,
            b':' => {
                let Some(pending) = self.next else {
                    return Err(Stop::Fault("Expected string key before ':'"));
                };
                if !matches!(self.stack.last(), Some(Frame::Object { .. })) {
                    return Err(Stop::Fault("':' not as part of an object"));
                }
                if pending != Pending::String {
                    return Err(Stop::Fault("Object keys must be strings"));
                }
                self.stack.push(Frame::Key);
                self.next = None;
            }
            b',' => {
                if self.next.is_none() || self.stack.is_empty() {
                    return Err(Stop::Fault("Expected value before ','"));
                }
                match self.stack.last_mut() {
                    Some(Frame::Array { has_element }) => *has_element = true,
                    Some(Frame::Key) => {
                        self.stack.pop();
                        if let Some(Frame::Object { has_pair }) = self.stack.last_mut() {
                            *has_pair = true;
                        }
                    }
                    _ => return Err(Stop::Fault("Objects must consist of key:value pairs")),
                }
                self.next = None;
            }
            b']' => {
                let Some(Frame::Array { has_element }) = self.stack.last() else {
                    return Err(Stop::Fault("Unmatched ']'"));
                };
                if self.next.is_none() && *has_element {
                    return Err(Stop::Fault("Expected another array element"));
                }
                self.stack.pop();
                self.next = Some(Pending::Other);
            }
            _ => {
                // `}`
                let Some(top) = self.stack.last() else {
                    return Err(Stop::Fault("Unmatched '}'"));
                };
                if self.next.is_some() {
                    if !matches!(top, Frame::Key) {
                        return Err(Stop::Fault("Objects must consist of key:value pairs"));
                    }
                    self.stack.pop();
                } else {
                    match top {
                        Frame::Object { has_pair: true } => {
                            return Err(Stop::Fault("Expected another key-value pair"));
                        }
                        Frame::Object { has_pair: false } => {}
                        _ => return Err(Stop::Fault("Unmatched '}'")),
                    }
                }
                self.stack.pop();
                self.next = Some(Pending::Other);
            }
        }
        Ok(())
    }

    /// `scan`: one byte.
    fn feed(&mut self, ch: u8) -> Result<(), Stop> {
        self.column += 1;
        if ch == b'\n' {
            self.line += 1;
            self.column = 0;
        }
        if self.string_state == 0 {
            let structural = matches!(ch, b'[' | b'{' | b',' | b':' | b']' | b'}');
            let whitespace = matches!(ch, b' ' | b'\t' | b'\r' | b'\n');
            if structural || whitespace || ch == b'"' {
                self.check_literal()?;
                if structural {
                    // The finished top-level value is handed back before the token runs, but
                    // only counts if the token raises nothing: a token's fault wins over it.
                    let pending = self.complete();
                    if pending {
                        self.next = None;
                    }
                    self.token(ch)?;
                    if pending {
                        self.emit()?;
                    }
                }
            } else if ch == 0 {
                // The token before the NUL is checked first, and a value it completes is dropped
                // with the fault: jq returns the error and not the value ([`INVALID_CHARACTER`]).
                self.check_literal()?;
                return Err(Stop::Fault(INVALID_CHARACTER));
            } else {
                self.token.push(ch);
            }
            if ch == b'"' {
                self.string_state = 1;
            }
            self.complete_and_emit()
        } else if ch == b'"' && self.string_state == 1 {
            check_string(&self.token)?;
            self.token.clear();
            self.value(Pending::String)?;
            self.string_state = 0;
            self.complete_and_emit()
        } else {
            self.token.push(ch);
            self.string_state = if ch == b'\\' && self.string_state == 1 {
                2
            } else {
                1
            };
            Ok(())
        }
    }

    fn complete_and_emit(&mut self) -> Result<(), Stop> {
        if self.complete() {
            self.next = None;
            self.emit()?;
        }
        Ok(())
    }

    /// End of text: an open string or container is unfinished; a bare token still waiting is
    /// checked now.
    fn finish(&mut self) -> Result<(), Stop> {
        if self.string_state != 0 {
            return Err(Stop::Fault("Unfinished string"));
        }
        self.check_literal()?;
        if !self.stack.is_empty() {
            return Err(Stop::Fault("Unfinished JSON term"));
        }
        self.complete_and_emit()
    }
}

/// The diagnostic `jv_parse` gives for `text`, without its trailing `(while parsing '...')`, or
/// `None` when jq's parser reads `text` as exactly one JSON value.
///
/// A text that opens with part of the BOM and departs from it is `Malformed BOM` before the
/// parser runs, as in `jv_parser_set_buf` (#5804); the stream routes ([`jq_stream_fault`]) do not
/// make that check.
///
/// `text` is parsed whole, NULs included: jq's parser takes a length, not a C string.
pub(crate) fn jq_parse_message(text: &[u8]) -> Option<String> {
    if malformed_bom(text) {
        return Some(String::from("Malformed BOM"));
    }
    jq_parse_fault(text, 1, 0, JQ_MAX_PARSING_DEPTH).map(|fault| fault.message)
}

/// Whether `text` opens with part of the UTF-8 BOM and then departs from it (#5804).
///
/// `jv_parser_set_buf` matches the first bytes against `EF BB BF` one at a time; a byte that
/// matches advances, and the first mismatch after at least one match is `Malformed BOM`. A whole
/// BOM is skipped, and a text that does not start with `EF` is not a BOM at all. The mismatching
/// byte has to be there: a text that ends inside the prefix is left to the parser.
fn malformed_bom(text: &[u8]) -> bool {
    let matched = text
        .iter()
        .zip(UTF8_BOM)
        .take_while(|(byte, bom)| byte == bom)
        .count();
    0 < matched && matched < UTF8_BOM.len() && matched < text.len()
}

/// What stopped jq's parser on a text it refuses (#5497).
struct ParseFault {
    /// Whether it stopped on [`JQ_MAX_PARSING_DEPTH`].
    depth: bool,
    /// The byte of `text` it stopped on, or `text`'s length when the fault is at its end.
    offset: usize,
    /// jq's diagnostic, worded as [`jq_parse_message`] words it.
    message: String,
}

/// [`jq_parse_message`] for a text that starts at `line` and `column` of a longer input, so the
/// position in the message is the one jq names for that input, refusing a bracket once `limit`
/// stack entries are open.
fn jq_parse_fault(text: &[u8], line: usize, column: usize, limit: usize) -> Option<ParseFault> {
    let full = text.len();
    let text = text.strip_prefix(UTF8_BOM).unwrap_or(text);
    let bom = full - text.len();
    let mut parser = Parser::new(line, column, limit);
    let mut offset = full;
    let outcome = text
        .iter()
        .enumerate()
        .try_for_each(|(at, &byte)| {
            offset = bom + at;
            parser.feed(byte)
        })
        .map_err(|stop| (stop, false))
        .and_then(|()| {
            offset = full;
            parser.finish().map_err(|stop| (stop, true))
        });
    let (depth, message) = match outcome {
        Err((Stop::ExtraValues, _)) => (false, String::from("Unexpected extra JSON values")),
        Err((Stop::Fault(fault), at_eof)) => (
            fault == DEPTH_FAULT,
            if at_eof {
                format!(
                    "{fault} at EOF at line {}, column {}",
                    parser.line, parser.column
                )
            } else {
                format!("{fault} at line {}, column {}", parser.line, parser.column)
            },
        ),
        Ok(()) if parser.emitted == 0 => (false, String::from("Expected JSON value")),
        Ok(()) => return None,
    };
    Some(ParseFault {
        depth,
        offset,
        message,
    })
}

/// Whether a `[` or `{` of `text` opens with `limit` entries already on jq's parse stack, an
/// array holding one and an object two (#5497): the count [`Parser::open`] refuses at, kept
/// for the brackets alone. A container can only open as a value, so every object above it has
/// its key read, and jq never refuses the key itself.
///
/// It reads strings with [`string_literal_end`](crate::json::light::string_literal_end), the
/// splitter's own scanner, and gives up (`false`) on one that scanner rejects: the document is
/// malformed there, and its first fault in jq's order is for the route's own handling, not for
/// this check.
fn stack_reaches(text: &[u8], limit: usize) -> bool {
    let mut weights: Vec<u8> = Vec::new();
    let mut entries = 0usize;
    let mut at = 0;
    while let Some(&byte) = text.get(at) {
        match byte {
            b'"' => match crate::json::light::string_literal_end(text, at) {
                Some(end) => {
                    at = end;
                    continue;
                }
                None => return false,
            },
            b'[' | b'{' => {
                if entries >= limit {
                    return true;
                }
                let weight = if byte == b'[' { 1 } else { 2 };
                entries += usize::from(weight);
                weights.push(weight);
            }
            b']' | b'}' => entries -= weights.pop().map_or(0, usize::from),
            _ => {}
        }
        at += 1;
    }
    false
}

/// jq's message when its parser, reading `chunks` in order from `line` and `column` of its input
/// as one stream of top-level values, stops on a fault, or `None` when it reads every value
/// (#5555).
///
/// For a route that has already found its own reason to refuse a document and now has to word it
/// the way jq's `main` prints it: `jq: parse error: <message>`. The fault is the first in the
/// stream, so a caller passes the text from where its own check stopped, or all of it.
///
/// A byte-order mark is a fault like any other byte: jq skips the one at the front of its input,
/// so the caller has stripped it (`strip_leading_json_bom`) before the first chunk.
#[doc(hidden)]
pub fn jq_stream_fault<B: AsRef<[u8]>>(
    chunks: impl IntoIterator<Item = B>,
    line: usize,
    column: usize,
) -> Option<String> {
    jq_stream_fault_end(chunks, line, column).map(|(message, _)| message)
}

/// [`jq_stream_fault`], and the `(line, column)` jq's parser stands on when it stops (#5923).
///
/// jq keeps those counters across a fault: it drops the rest of the read that held the fault, and
/// the bytes it drops are never scanned, so a second fault is placed from where the first left the
/// parser, not from where the second sits in the text. The same position is the one the message
/// names, because the message is built when the parser stops. `None` when the parser reads every
/// value.
#[doc(hidden)]
pub fn jq_stream_fault_end<B: AsRef<[u8]>>(
    chunks: impl IntoIterator<Item = B>,
    line: usize,
    column: usize,
) -> Option<(String, (usize, usize))> {
    let mut parser = Parser::new(line, column, JQ_MAX_PARSING_DEPTH);
    parser.multi = true;
    for chunk in chunks {
        for &byte in chunk.as_ref() {
            if let Err(Stop::Fault(fault)) = parser.feed(byte) {
                return Some((
                    format!("{fault} at line {}, column {}", parser.line, parser.column),
                    (parser.line, parser.column),
                ));
            }
        }
    }
    match parser.finish() {
        Err(Stop::Fault(fault)) => Some((
            format!(
                "{fault} at EOF at line {}, column {}",
                parser.line, parser.column
            ),
            (parser.line, parser.column),
        )),
        _ => None,
    }
}

/// jq's parser over its input stream, fed a byte at a time, for a reader that only needs to know at
/// which bytes it refuses the stream (#7575). After a refusal it starts afresh, as jq's parser is
/// reset after one; the caller drops what jq's reader drops with it.
#[doc(hidden)]
pub struct JqStreamFaults(Parser);

impl JqStreamFaults {
    /// A parser at the front of the stream.
    pub fn new() -> Self {
        let mut parser = Parser::new(1, 0, JQ_MAX_PARSING_DEPTH);
        parser.multi = true;
        Self(parser)
    }

    /// Whether jq's parser refuses the stream at `byte`. A BOM jq skips is never fed.
    pub fn feed(&mut self, byte: u8) -> bool {
        match self.0.feed(byte) {
            Err(Stop::Fault(_)) => {
                *self = Self::new();
                true
            }
            _ => false,
        }
    }
}

impl Default for JqStreamFaults {
    fn default() -> Self {
        Self::new()
    }
}

/// What [`JqOpenTail::read`] found in the bytes it was given.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TailRead {
    /// The value is still open after the last byte, with no fault met: the next file goes on with it.
    Open,
    /// jq's parser refused a byte.
    Fault,
    /// The value closed, at the byte the offset names; what follows it is not this reader's.
    Closed(usize),
}

/// jq's parser reading the one value a file ends inside, a piece at a time (#7750): whether it meets a
/// fault, closes the value, or is still inside it once the piece is read. The state is kept between
/// pieces, so a value spread over many files is read once in all, each piece where its file is
/// reached, and not again from the value's first byte at every file boundary.
///
/// The verdicts are [`jq_stream_fault_offset`]'s over the same bytes fed from the value's first byte.
/// Two readers give them. A plain JSON value (RFC 8259, no `\u` escape, nested less than a hundred
/// deep), the text nearly every value spread over files is, is read by a scan that knows only that
/// grammar and costs a few instructions a byte; jq's parser accepts every such prefix and closes such
/// a value on the same byte. At the first byte that scan cannot vouch for (anything outside that
/// grammar, a fault included) the reader turns to jq's parser itself and reads the value again from
/// its first byte, once, and goes on with that parser from then on. That parser keeps no line or
/// column, which only a message would name, and steps over the plain bytes of a string (not `"`, `\`
/// or a control character, and not within the escape a `\` starts) without storing them: they decide
/// nothing in jq's check of the string.
#[doc(hidden)]
pub struct JqOpenTail {
    plain: Option<PlainScan>,
    parser: Parser,
    /// The bytes after a `\` still read one at a time: the escape, up to four hex digits, and the
    /// next six bytes, which the check of a high surrogate reads for its low half.
    escape_tail: u8,
}

/// Where [`PlainScan`] stands between two bytes.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PlainExpect {
    /// A value, or a container's close right after its opener (`[]`, `{}`).
    ValueOrClose,
    /// A value (after `,` in an array, or `:`).
    Value,
    /// A key, or the close right after `{`.
    KeyOrClose,
    /// A key (after `,` in an object).
    Key,
    /// The `:` after a key.
    Colon,
    /// A `,` or the close of the container a value ended in.
    CommaOrClose,
}

/// The scan of a plain JSON value [`JqOpenTail`] tries first.
struct PlainScan {
    /// The open containers, `[` or `{`.
    stack: Vec<u8>,
    expect: PlainExpect,
    /// 0 outside a string, 1 inside, 2 after a `\`.
    string: u8,
    /// The string open is a key.
    key: bool,
    /// A number or literal not yet ended (it may go on in the next piece).
    token: Vec<u8>,
}

/// What [`PlainScan::read`] found.
enum PlainRead {
    Open,
    Closed(usize),
    /// A byte the scan cannot vouch for: jq's parser decides.
    Unsure,
}

impl PlainScan {
    fn new() -> Self {
        Self {
            stack: Vec::new(),
            expect: PlainExpect::Value,
            string: 0,
            key: false,
            token: Vec::new(),
        }
    }

    /// A value has ended: what may come next, or `None` when it was the top-level one.
    fn value_done(&mut self) -> Option<()> {
        match self.stack.last() {
            None => None,
            Some(_) => {
                self.expect = PlainExpect::CommaOrClose;
                Some(())
            }
        }
    }

    /// Whether `token` is a JSON number or `true`, `false`, `null`.
    fn plain_token(token: &[u8]) -> bool {
        if matches!(token, b"true" | b"false" | b"null") {
            return true;
        }
        let mut at = usize::from(token.first() == Some(&b'-'));
        let digits = |at: &mut usize| {
            let from = *at;
            while token.get(*at).is_some_and(u8::is_ascii_digit) {
                *at += 1;
            }
            *at - from
        };
        match token.get(at) {
            Some(b'0') => at += 1,
            Some(b'1'..=b'9') => {
                digits(&mut at);
            }
            _ => return false,
        }
        if token.get(at) == Some(&b'.') {
            at += 1;
            if digits(&mut at) == 0 {
                return false;
            }
        }
        if matches!(token.get(at), Some(b'e' | b'E')) {
            at += 1;
            if matches!(token.get(at), Some(b'+' | b'-')) {
                at += 1;
            }
            if digits(&mut at) == 0 {
                return false;
            }
        }
        at == token.len()
    }

    fn read(&mut self, bytes: &[u8]) -> PlainRead {
        use PlainExpect::{Colon, CommaOrClose, Key, KeyOrClose, Value, ValueOrClose};
        let mut at = 0;
        while at < bytes.len() {
            if self.string == 1 {
                at += plain_string_run(&bytes[at..]);
                let Some(&byte) = bytes.get(at) else {
                    break;
                };
                at += 1;
                match byte {
                    b'"' => {
                        self.string = 0;
                        if self.key {
                            self.key = false;
                            self.expect = Colon;
                        } else if self.value_done().is_none() {
                            return PlainRead::Closed(at);
                        }
                    }
                    b'\\' => self.string = 2,
                    _ => return PlainRead::Unsure,
                }
                continue;
            }
            let byte = bytes[at];
            if self.string == 2 {
                if !matches!(byte, b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') {
                    return PlainRead::Unsure;
                }
                self.string = 1;
                at += 1;
                continue;
            }
            let delimiter = matches!(
                byte,
                b' ' | b'\t' | b'\r' | b'\n' | b'[' | b'{' | b']' | b'}' | b',' | b':' | b'"'
            );
            if !delimiter {
                // A number or literal: read to its end as one run.
                if self.token.is_empty() && !matches!(self.expect, Value | ValueOrClose) {
                    return PlainRead::Unsure;
                }
                let from = at;
                while bytes.get(at).is_some_and(|&b| {
                    !matches!(
                        b,
                        b' ' | b'\t'
                            | b'\r'
                            | b'\n'
                            | b'['
                            | b'{'
                            | b']'
                            | b'}'
                            | b','
                            | b':'
                            | b'"'
                    )
                }) {
                    at += 1;
                }
                if at == bytes.len() {
                    // It may go on in the next piece.
                    self.token.extend_from_slice(&bytes[from..]);
                    break;
                }
                let plain = if self.token.is_empty() {
                    Self::plain_token(&bytes[from..at])
                } else {
                    self.token.extend_from_slice(&bytes[from..at]);
                    let plain = Self::plain_token(&self.token);
                    self.token.clear();
                    plain
                };
                if !plain {
                    return PlainRead::Unsure;
                }
                // A token is never the top-level value here: the scan starts at `[`, `{` or `"`.
                self.expect = CommaOrClose;
                continue;
            }
            if !self.token.is_empty() {
                // A token the last piece ended in, ended by this piece's first byte.
                if !Self::plain_token(&self.token) {
                    return PlainRead::Unsure;
                }
                self.token.clear();
                self.expect = CommaOrClose;
            }
            at += 1;
            match (byte, self.expect) {
                (b' ' | b'\t' | b'\r' | b'\n', _) => {}
                (b'"', Value | ValueOrClose) => self.string = 1,
                (b'"', Key | KeyOrClose) => {
                    self.string = 1;
                    self.key = true;
                }
                (b'[' | b'{', Value | ValueOrClose) => {
                    if self.stack.len() >= 100 {
                        return PlainRead::Unsure;
                    }
                    self.stack.push(byte);
                    self.expect = if byte == b'[' {
                        ValueOrClose
                    } else {
                        KeyOrClose
                    };
                }
                (b':', Colon) => self.expect = Value,
                (b',', CommaOrClose) => {
                    self.expect = if self.stack.last() == Some(&b'[') {
                        Value
                    } else {
                        Key
                    };
                }
                (b']', CommaOrClose | ValueOrClose) if self.stack.last() == Some(&b'[') => {
                    self.stack.pop();
                    if self.value_done().is_none() {
                        return PlainRead::Closed(at);
                    }
                }
                (b'}', CommaOrClose | KeyOrClose) if self.stack.last() == Some(&b'{') => {
                    self.stack.pop();
                    if self.value_done().is_none() {
                        return PlainRead::Closed(at);
                    }
                }
                _ => return PlainRead::Unsure,
            }
        }
        PlainRead::Open
    }
}

impl JqOpenTail {
    /// A reader at the first byte of a value.
    pub fn new() -> Self {
        let mut parser = Parser::new(1, 0, JQ_MAX_PARSING_DEPTH);
        parser.multi = true;
        Self {
            plain: Some(PlainScan::new()),
            parser,
            escape_tail: 0,
        }
    }

    /// Reads `text[from..]`: `text` is the value from its first byte, of which the reader has read
    /// `text[..from]` already. The verdict's offset is in `text`.
    pub fn read(&mut self, text: &[u8], from: usize) -> TailRead {
        if let Some(plain) = self.plain.as_mut() {
            match plain.read(&text[from..]) {
                PlainRead::Open => return TailRead::Open,
                PlainRead::Closed(at) => return TailRead::Closed(from + at),
                PlainRead::Unsure => {
                    // jq's parser decides, from the value's first byte.
                    self.plain = None;
                    return self.read_by_parser(text, 0);
                }
            }
        }
        self.read_by_parser(text, from)
    }

    fn read_by_parser(&mut self, text: &[u8], mut at: usize) -> TailRead {
        let bytes = text;
        while at < bytes.len() {
            if self.parser.string_state == 1 && self.escape_tail == 0 {
                at += plain_string_run(&bytes[at..]);
                if at == bytes.len() {
                    break;
                }
            }
            let byte = bytes[at];
            if self.parser.string_state != 0 {
                if self.parser.string_state == 2 {
                    self.escape_tail = 11;
                } else if self.escape_tail > 0 {
                    self.escape_tail -= 1;
                }
            } else {
                self.escape_tail = 0;
            }
            if self.parser.feed(byte).is_err() {
                return TailRead::Fault;
            }
            at += 1;
            if self.parser.emitted > 0 {
                return TailRead::Closed(at);
            }
        }
        TailRead::Open
    }
}

impl Default for JqOpenTail {
    fn default() -> Self {
        Self::new()
    }
}

/// How many leading bytes of `bytes`, inside a string, are plain: not `"`, `\` and not below `0x20`.
/// Eight bytes at a time, as a word: a byte below `0x20`, or one equal to either mark, sets the high
/// bit of its lane in the test.
fn plain_string_run(bytes: &[u8]) -> usize {
    const ONES: u64 = 0x0101_0101_0101_0101;
    const HIGHS: u64 = 0x8080_8080_8080_8080;
    let special = |word: u64| {
        let below = word.wrapping_sub(ONES * 0x20) & !word;
        let quote = word ^ (ONES * u64::from(b'"'));
        let slash = word ^ (ONES * u64::from(b'\\'));
        (below | (quote.wrapping_sub(ONES) & !quote) | (slash.wrapping_sub(ONES) & !slash)) & HIGHS
    };
    let mut at = 0;
    while at + 8 <= bytes.len() {
        let word = u64::from_le_bytes(bytes[at..at + 8].try_into().expect("eight bytes"));
        if special(word) != 0 {
            break;
        }
        at += 8;
    }
    while at < bytes.len() && !matches!(bytes[at], b'"' | b'\\' | 0..=0x1f) {
        at += 1;
    }
    at
}

/// jq's parser reading `chunks` from `(line, column)` without reaching the end of the text (#7024): the
/// first fault it meets in them (worded as [`jq_stream_fault`] words it), or whether it stands at a
/// boundary between top-level values once they are read (no container, string, token or value
/// pending), where a parser started afresh would go on exactly as this one does.
///
/// For a reader that words a stream's first fault without holding the stream: what it has read up to
/// such a boundary leaves nothing in jq's parser but its position.
#[doc(hidden)]
pub fn jq_stream_prefix_fault<B: AsRef<[u8]>>(
    chunks: impl IntoIterator<Item = B>,
    line: usize,
    column: usize,
) -> Result<bool, String> {
    let mut parser = Parser::new(line, column, JQ_MAX_PARSING_DEPTH);
    parser.multi = true;
    for chunk in chunks {
        for &byte in chunk.as_ref() {
            if let Err(Stop::Fault(fault)) = parser.feed(byte) {
                return Err(format!(
                    "{fault} at line {}, column {}",
                    parser.line, parser.column
                ));
            }
        }
    }
    Ok(parser.string_state == 0
        && parser.token.is_empty()
        && parser.stack.is_empty()
        && parser.next.is_none())
}

/// The index of the chunk jq's parser is reading when it meets the first fault of the stream the
/// `chunks` make, and whether that fault is at the end of the text (`... at EOF`), or `None` when
/// it reads every value (#6485). A fault at the end is the last chunk's, since the parser is
/// waiting for more where they end.
///
/// For a caller that must say which input file a fault is in: jq's reader has opened every file up
/// to that one, and none after it unless the fault is at the end of the text.
#[doc(hidden)]
pub fn jq_stream_fault_chunk<B: AsRef<[u8]>>(
    chunks: impl IntoIterator<Item = B>,
) -> Option<(usize, bool)> {
    let mut parser = Parser::new(1, 0, JQ_MAX_PARSING_DEPTH);
    parser.multi = true;
    let mut count = 0;
    for chunk in chunks {
        count += 1;
        for &byte in chunk.as_ref() {
            if let Err(Stop::Fault(_)) = parser.feed(byte) {
                return Some((count - 1, false));
            }
        }
    }
    match parser.finish() {
        Err(Stop::Fault(_)) => count.checked_sub(1).map(|last| (last, true)),
        _ => None,
    }
}

/// Whether `message` is jq's parse-depth refusal, which jq's `main` prints as a parse error.
#[doc(hidden)]
pub fn is_jq_depth_fault(message: &str) -> bool {
    message.starts_with(DEPTH_FAULT)
}

/// The byte of `text` at which jq's parser, reading it from its start, refuses a bracket past
/// [`JQ_MAX_PARSING_DEPTH`], or `None` when it stops on anything else first (#5497).
///
/// For a caller that must place jq's depth refusal in its input, where a validator with a
/// limit of its own stops somewhere else.
#[doc(hidden)]
pub fn jq_depth_fault_offset(text: &[u8]) -> Option<usize> {
    jq_parse_fault(text, 1, 0, JQ_MAX_PARSING_DEPTH)
        .filter(|fault| fault.depth)
        .map(|fault| fault.offset)
}

/// The byte of `text` at which jq's parser, reading it as [`jq_stream_fault_end`] reads it, meets
/// the first fault in the stream of top-level values `text` holds, whatever the fault (#7470,
/// #7611): the bracket it refuses for its depth limit, the delimiter after a bad token, a string's
/// closing quote, a stray byte. `None` when it reads to the end without one, which leaves only a
/// fault at the end of the text (`... at EOF`).
///
/// It reads only as far as the first fault, so a caller can learn where jq stops in a long text
/// for the cost of the bytes before that point. The parser reads a byte at a time and never looks
/// ahead, so the bytes after the one returned change neither the fault nor anything before it.
#[doc(hidden)]
pub fn jq_stream_fault_offset(text: &[u8]) -> Option<usize> {
    let mut parser = Parser::new(1, 0, JQ_MAX_PARSING_DEPTH);
    parser.multi = true;
    for (at, &byte) in text.iter().enumerate() {
        if let Err(Stop::Fault(_)) = parser.feed(byte) {
            return Some(at);
        }
    }
    None
}

/// Where a document checked against jq's parse-depth limit came from (#5497).
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InputSource {
    /// A document of the input stream, as jq's parser reads it.
    Stream,
    /// The `[...]` `--slurp` joins every document into. jq parses the documents, never the
    /// array, so the limit applies to each member, and the files are gone by the time it is
    /// indexed, so the message has no position.
    Slurped,
}

/// jq's message when its parse-depth limit refuses the document `text`, whose index has the
/// balanced parentheses `bp`, or `None` when jq's parser gets past every bracket in it (#5497).
///
/// `position` places a [`InputSource::Stream`] document in its input as jq counts: the 1-based
/// line its first byte is on, and the bytes before it on that line. It is asked only when the
/// parser runs, so a caller can count lines there without charging every document for it.
///
/// Only the depth limit is reported. A document whose first fault is anything else is left to
/// the route's own handling, so this refuses nothing jq's limit does not.
///
/// Two cheaper reads come first, so the parser runs only on a document it will refuse. A `[` or
/// `{` is refused once [`JQ_MAX_PARSING_DEPTH`] entries are open, and no container adds more
/// than two, so the refused bracket is at least the 129th nested one. The BP has one open per
/// container and one per leaf, so its excess is at most the container depth plus one, and a BP
/// that never rises above 128 cannot hold a refused bracket. That costs one popcount per 64
/// parentheses ([`BalancedParens::max_excess_exceeds`](crate::trees::BalancedParens::max_excess_exceeds)).
/// A document that does rise above 128 is walked for jq's stack alone ([`stack_reaches`]), its
/// strings skipped whole, which is several times faster than the parser's byte-at-a-time
/// tokenizing, and only a document that walk refuses is parsed, for jq's message.
#[doc(hidden)]
pub fn jq_input_depth_fault<W: AsRef<[u64]>>(
    text: &[u8],
    bp: &crate::trees::BalancedParens<W>,
    source: InputSource,
    position: impl FnOnce() -> (usize, usize),
) -> Option<String> {
    // The slurp wrapper adds one level to every member, so the bound moves with the limit.
    let wrapper = usize::from(source == InputSource::Slurped);
    if !bp.max_excess_exceeds(JQ_MAX_PARSING_DEPTH / 2 + wrapper) {
        return None;
    }
    if !stack_reaches(text, JQ_MAX_PARSING_DEPTH + wrapper) {
        return None;
    }
    let (line, column) = match source {
        InputSource::Stream => position(),
        InputSource::Slurped => (1, 0),
    };
    let fault = jq_parse_fault(text, line, column, JQ_MAX_PARSING_DEPTH + wrapper)?;
    fault.depth.then(|| match source {
        InputSource::Stream => fault.message,
        InputSource::Slurped => String::from(DEPTH_FAULT),
    })
}

#[cfg(test)]
std::thread_local! {
    /// How many times [`document_depth_fault`] computed a verdict rather than reading the one its
    /// index holds (#8330), for the test that pins one computation per index.
    static DOCUMENT_DEPTH_SCANS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// jq's message when its parse-depth limit refuses the input `cursor` stands in, or `None` (#8330):
/// the check the library's jq-mode document entries make before a program runs, as `succinctly jq`
/// does on each document it reads ([`jq_input_depth_fault`], #5497).
///
/// jq reads the text as a stream of top-level values and hands each to the program as it completes
/// it. When its parser refuses a bracket for depth it stops there: the values completed before the
/// one holding the bracket have been answered, and that value and everything after it never reach
/// a program. So a cursor is refused exactly when it stands at or after the start of the top-level
/// value holding jq's refused bracket, whatever node it stands on within it: a cursor `.[0]` into
/// `[1, <256 levels>]` is refused, as jq refuses `.[0]` over that text, while the `1` of
/// `1 <300 levels>` answers, as jq prints `1` before it refuses. A text whose first fault in jq's
/// order is something other than the depth limit is not refused here, as the CLI's check refuses
/// only what jq's depth limit refuses.
///
/// The position in the message counts from line 1, column 0 at the start of the text, as jq counts
/// it from the start of its input. Computed once per index, on the first call, and read from the
/// index on every later one ([`JsonIndex::jq_depth_fault_cell`](crate::json::JsonIndex)): a caller
/// that indexes once and evaluates many programs pays for one check, and each later call compares
/// two positions.
///
/// A document the jq reindex bridge wrote out from a value (`OwnedValue::reindexed`) is never
/// refused: it was not parsed by jq, and a program may build a value deeper than jq can parse.
pub(crate) fn document_depth_fault<'a, W: AsRef<[u64]>>(
    cursor: &crate::json::light::JsonCursor<'a, W>,
) -> Option<&'a str> {
    let index = cursor.index();
    if index.is_reindex() {
        return None;
    }
    let (message, from) = index
        .jq_depth_fault_cell()
        .get_or_init(|| {
            #[cfg(test)]
            DOCUMENT_DEPTH_SCANS.with(|scans| scans.set(scans.get() + 1));
            document_depth_verdict(cursor.text(), index)
        })
        .as_ref()?;
    (cursor.bp_position() >= *from).then_some(&**message)
}

/// The verdict [`document_depth_fault`] caches: jq's message and the balanced-parentheses position
/// of the top-level value holding the bracket jq refuses, or `None`.
///
/// The same two cheap reads as [`jq_input_depth_fault`] come first, so only a text that rises past
/// 128 nested containers is parsed: the balanced parentheses never rise above 128 (one popcount per
/// 64 of them), or jq's stack, kept for the brackets alone, never reaches the limit.
fn document_depth_verdict<W: AsRef<[u64]>>(
    text: &[u8],
    index: &crate::json::JsonIndex<W>,
) -> Option<(alloc::boxed::Box<str>, usize)> {
    if !index.bp().max_excess_exceeds(JQ_MAX_PARSING_DEPTH / 2)
        || !stack_reaches(text, JQ_MAX_PARSING_DEPTH)
    {
        return None;
    }
    let (offset, message) = stream_depth_fault(text)?;
    // The top-level value holding the refused bracket: the last one that starts at or before it.
    let mut value = index.root(text);
    let mut from = 0;
    while let Some(start) = value.text_position() {
        if start > offset {
            break;
        }
        from = value.bp_position();
        match value.next_sibling() {
            Some(next) => value = next,
            None => break,
        }
    }
    Some((message.into_boxed_str(), from))
}

/// Where jq's parser, reading `text` from line 1, column 0 as a stream of top-level values (a
/// leading byte-order mark skipped, as jq skips it), refuses a bracket for its depth limit, and its
/// message; `None` when it reads to the end, or stops on another fault first (#8330).
fn stream_depth_fault(text: &[u8]) -> Option<(usize, String)> {
    let body = text.strip_prefix(UTF8_BOM).unwrap_or(text);
    let bom = text.len() - body.len();
    let mut parser = Parser::new(1, 0, JQ_MAX_PARSING_DEPTH);
    parser.multi = true;
    for (at, &byte) in body.iter().enumerate() {
        if let Err(Stop::Fault(fault)) = parser.feed(byte) {
            return (fault == DEPTH_FAULT).then(|| {
                (
                    bom + at,
                    format!("{fault} at line {}, column {}", parser.line, parser.column),
                )
            });
        }
    }
    None
}

#[cfg(test)]
mod tests;
