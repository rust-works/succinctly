//! A one-pass reader for the JSON that `fromjson` is almost always handed (#5675).
//!
//! The general route (`validate_jq_lenient`, a semi-index, then `to_owned`) is three passes and
//! half a dozen allocations for a 90-byte record, 1.75 us a call against jq's 0.9. This reads text
//! that is plain RFC 8259 straight into an [`OwnedValue`] and answers `None` for everything else,
//! so the general route still decides every case it did: the leniencies jq has (`nan`,
//! leading zeros, `Infinity`), a repeated key, a surrogate escape, a depth near the limit, and
//! every error and its message.
//!
//! What it accepts it builds exactly as `to_owned` does: a number goes through
//! [`OwnedValue::from_number_literal`] from its own spelling, an object through
//! [`ObjectBuilder`](super::eval_generic::ObjectBuilder), a string as the decoded text. The
//! differential tests at the foot of this file hold the two to that over generated documents. The
//! grammar is written twice (here, and in `json::validate` with `to_owned`), so a change to what
//! the general route accepts or builds has to be mirrored here or declined here.
//!
//! `tonumber` reaches this only through its `is_ok()` probe on the error path.
//!
//! The stream loaders read through it too (#6110): `--slurpfile` and the lazy `inputs` producer
//! hand it a document or a whole stream and fall back to their own routes when it declines.

use alloc::string::String;
use alloc::vec::Vec;

use super::eval::{transpose_exceeds_cap, JqSemantics};
use super::eval_generic::{ObjectBuilder, SiblingShape};
use super::value::{
    ArrayVec, NumberRepr, ObjectMap, OwnedValue, SharableLiteral, SharableString,
    ARRAY_EXTERNAL_MIN_BYTES,
};

/// Deeper than this the general route decides (it enforces the document nesting ceilings and
/// words the refusal).
///
/// This is the validator's own ceiling ([`crate::json::validate::MAX_NESTING_DEPTH`], which the
/// assertion below holds it to), not a smaller one (#6614). The walk tries this reader on every
/// child of a container (`plain_owned_jq`), and a subtree it declines for depth has cost the whole
/// descent to the limit before the walk tries that node's own children, one level shallower each
/// time. At 64 that made a tree of 40 nodes nested in a chain (80 levels) read 2x slower than one
/// of 30 (60 levels): `[.[] | recurse(empty)]` over 200,000 nodes, 0.09 s at 30 and 0.19 s from 40
/// (Apple M5). The recursion costs 128 frames of native stack, which every caller has: the
/// evaluation thread has 256 MB and a library caller's 2 MiB holds it with room to spare.
pub(crate) const MAX_DEPTH: usize = 128;

// The reader must never accept what a ceiling of the general route refuses.
const _: () = assert!(MAX_DEPTH <= crate::json::validate::MAX_NESTING_DEPTH);
const _: () = assert!(MAX_DEPTH <= super::eval_generic::MAX_NESTING_DEPTH);

/// `text` as an [`OwnedValue`] if it is one plain JSON value, optionally surrounded by JSON
/// whitespace; `None` when it is anything else, for the caller's general route to decide.
pub fn parse_plain(text: &str) -> Option<OwnedValue> {
    parse_plain_sized(text, 0)
}

/// [`parse_plain`], with room for `capacity` members if the value is an object (#7260): a stream
/// of records sizes each document's map from the ones before it, as an array sizes its elements'
/// ([`SiblingShape`], #5594), instead of growing every record's map from empty.
pub(crate) fn parse_plain_sized(text: &str, capacity: usize) -> Option<OwnedValue> {
    let mut reader = Reader {
        text: Some(text),
        bytes: text.as_bytes(),
        at: 0,
        nodes: 0,
        scratch: Vec::new(),
        in_array: false,
    };
    reader.space();
    let value = reader.value_sized(0, capacity, None)?;
    reader.space();
    (reader.at == reader.bytes.len()).then_some(value)
}

/// Every value of a stream of plain JSON values, or `None` if any one is anything else (#6110).
///
/// `text` is the stream as `--slurpfile` and `inputs` read it, its values separated and surrounded
/// by JSON white space. A `None` leaves the whole text to the caller's general route.
///
/// A value is taken only when white space or the end of the text follows it, so `[1][2]`,
/// `1[2]` and `"a""b"` (which a stream parser may split) are the general route's too.
pub fn parse_plain_stream(text: &str) -> Option<Vec<OwnedValue>> {
    let mut reader = Reader {
        text: Some(text),
        bytes: text.as_bytes(),
        at: 0,
        nodes: 0,
        scratch: Vec::new(),
        // Small arrays (< 16 KiB) in stream documents still slice out exact inline blocks and
        // reuse `scratch`; large top-level stream arrays (>= 16 KiB) hand `scratch` over
        // zero-copy without a 2x peak RSS copy or retaining `scratch` idle (#8568).
        in_array: false,
    };
    let mut values: Vec<OwnedValue> = Vec::new();
    // A stream of records is an array's elements to the sizing and the key sharing (#7260).
    let mut siblings = SiblingShape::default();
    loop {
        reader.space();
        if reader.at == reader.bytes.len() {
            return Some(values);
        }
        let capacity = siblings.capacity();
        let value = reader.value_sized(0, capacity, values.last_mut())?;
        siblings.push(object_len(&value), capacity);
        values.push(value);
        if let Some(next) = reader.bytes.get(reader.at) {
            if !matches!(next, b' ' | b'\t' | b'\n' | b'\r') {
                return None;
            }
        }
    }
}

/// The plain JSON value that starts at `bytes[start]`, with whatever follows it left alone, and
/// how many nodes the semi-index holds under it (values and object keys, not the value itself);
/// `None` when it is anything else, for the caller's general route to decide (#6125). `bytes` is a
/// document's text, so a string is checked for UTF-8 as it is cut.
///
/// The count lets the caller hold the read to the index: a text the index nests differently (a
/// stray quote earlier in a malformed document flips what is a string) is the walk's to judge.
pub(crate) fn parse_plain_at(bytes: &[u8], start: usize) -> Option<(OwnedValue, usize)> {
    let mut reader = Reader {
        text: None,
        bytes,
        at: start,
        nodes: 0,
        scratch: Vec::new(),
        in_array: false,
    };
    let value = reader.value(0)?;
    Some((value, reader.nodes - 1))
}

/// The transposed [`OwnedValue`] of a plain RFC 8259 JSON array of arrays (or `null` rows) that
/// starts at `bytes[start]`, and how many nodes the semi-index holds under it (values and object
/// keys, not the outer array itself); `None` when it is anything else (a non-array, a row that is
/// neither an array nor `null`, a leniency, a repeated key, a lone surrogate, deep nesting, or a
/// ragged input whose output exceeds `transpose`'s cap), for the caller's general route to decide
/// (#8362).
///
/// Streams row elements straight into the transposed column vectors in one pass without building
/// any intermediate row vectors. `subtree_nodes` is the semi-index's `subtree_size` for the outer
/// array, used to pre-size column vectors on uniform matrices after [`UNIFORM_PROBE_ROWS`] uniform
/// rows.
pub(crate) fn parse_plain_transpose_at(
    bytes: &[u8],
    start: usize,
    subtree_nodes: usize,
) -> Option<(OwnedValue, usize)> {
    let mut reader = Reader {
        text: None,
        bytes,
        at: start,
        nodes: 0,
        scratch: Vec::new(),
        in_array: true,
    };
    let value = reader.transpose_array(subtree_nodes)?;
    Some((value, reader.nodes - 1))
}

/// Uniform rows observed before pre-sizing column vectors from `subtree_nodes` (#8362).
const UNIFORM_PROBE_ROWS: usize = 4;

/// How deep [`plain_value_end`] follows a value; deeper is the caller's general route's.
///
/// Below every ceiling a parser the stream loaders cross-check against has (serde's 128 levels,
/// [`MAX_DEPTH`]), so a value it accepts is one each of them reads whole.
pub(crate) const PLAIN_END_MAX_DEPTH: usize = 64;

/// Where the plain RFC 8259 value at `bytes[start]` ends, if it is one: checked as the reader
/// checks it, and built into nothing (#7260). `None` for anything else, a value nested deeper
/// than [`PLAIN_END_MAX_DEPTH`] and a string holding a lone surrogate escape included, for the
/// caller's general route to decide; a high half followed by a low one is read as the reader reads
/// it (#7758).
///
/// What follows the value is not looked at. The lazy `inputs` scan finds a document and checks it
/// with this one pass, where it ran the splitter and then serde over the same text.
///
/// `text` is a `&str` because the walk checks no UTF-8: a string's run of ordinary bytes is skipped
/// whole, so bytes that are not UTF-8 would pass as a plain value (#7406). The caller's text has
/// been checked already, and the type keeps a byte-slice caller from handing it unchecked bytes.
pub(crate) fn plain_value_end(text: &str, start: usize) -> Option<usize> {
    let mut skip = Skip {
        bytes: text.as_bytes(),
        at: start,
    };
    skip.value(0)?;
    Some(skip.at)
}

/// Whether the four hex digits of a `\u` escape name a surrogate half: `Some(true)` for a high
/// one (U+D800..U+DBFF), `Some(false)` for a low one (U+DC00..U+DFFF), `None` for any other code.
fn surrogate_half(hex: &[u8]) -> Option<bool> {
    if !matches!(hex[0], b'd' | b'D') {
        return None;
    }
    match hex[1] {
        b'8' | b'9' | b'a' | b'b' | b'A' | b'B' => Some(true),
        b'c'..=b'f' | b'C'..=b'F' => Some(false),
        _ => None,
    }
}

/// [`plain_value_end`]'s walk: the grammar [`Reader`] reads, without building the value.
struct Skip<'a> {
    bytes: &'a [u8],
    at: usize,
}

/// Return the offset of the first byte in `bytes` that is `< 0x20`, `"` (`0x22`),
/// or `\` (`0x5c`), or `None` if every byte is an ordinary unescaped JSON string byte.
///
/// Uses an 8-byte SWAR loop before the scalar tail so plain strings and unescaped
/// runs advance 8 bytes per iteration on both x86_64 and ARM64.
#[inline]
fn find_string_special(bytes: &[u8]) -> Option<usize> {
    const LO_ONES: u64 = 0x0101_0101_0101_0101;
    const HI_BITS: u64 = 0x8080_8080_8080_8080;
    const QUOTE_SPLAT: u64 = 0x2222_2222_2222_2222;
    const SLASH_SPLAT: u64 = 0x5c5c_5c5c_5c5c_5c5c;
    const CTRL_SUB: u64 = 0x2020_2020_2020_2020;

    let mut i = 0usize;
    let len = bytes.len();
    while i + 8 <= len {
        let word = u64::from_le_bytes([
            bytes[i],
            bytes[i + 1],
            bytes[i + 2],
            bytes[i + 3],
            bytes[i + 4],
            bytes[i + 5],
            bytes[i + 6],
            bytes[i + 7],
        ]);
        // Byte < 0x20: (word - 0x20..20) borrows into the high bit iff byte < 0x20
        // (and high bit of original byte was 0, so non-ASCII >= 0x80 is excluded).
        let ctrl = word.wrapping_sub(CTRL_SUB) & !word & HI_BITS;
        let q = word ^ QUOTE_SPLAT;
        let quote = q.wrapping_sub(LO_ONES) & !q & HI_BITS;
        let s = word ^ SLASH_SPLAT;
        let slash = s.wrapping_sub(LO_ONES) & !s & HI_BITS;
        let mask = ctrl | quote | slash;
        if mask != 0 {
            return Some(i + (mask.trailing_zeros() >> 3) as usize);
        }
        i += 8;
    }
    while i < len {
        let b = bytes[i];
        if b < 0x20 || b == b'"' || b == b'\\' {
            return Some(i);
        }
        i += 1;
    }
    None
}

/// 256-entry lookup table mapping ASCII hex digits to `0..=15`, and all other bytes to `0xFF`.
const HEX_LUT: [u8; 256] = {
    let mut t = [0xFFu8; 256];
    let mut i = b'0';
    while i <= b'9' {
        t[i as usize] = i - b'0';
        i += 1;
    }
    let mut i = b'a';
    while i <= b'f' {
        t[i as usize] = i - b'a' + 10;
        i += 1;
    }
    let mut i = b'A';
    while i <= b'F' {
        t[i as usize] = i - b'A' + 10;
        i += 1;
    }
    t
};

#[inline]
fn parse_hex4(bytes: &[u8]) -> Option<u32> {
    if bytes.len() < 4 {
        return None;
    }
    let d0 = HEX_LUT[bytes[0] as usize];
    let d1 = HEX_LUT[bytes[1] as usize];
    let d2 = HEX_LUT[bytes[2] as usize];
    let d3 = HEX_LUT[bytes[3] as usize];
    if (d0 | d1 | d2 | d3) & 0xF0 != 0 {
        return None;
    }
    Some((u32::from(d0) << 12) | (u32::from(d1) << 8) | (u32::from(d2) << 4) | u32::from(d3))
}

impl Skip<'_> {
    #[inline]
    fn space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    fn value(&mut self, depth: usize) -> Option<()> {
        match *self.bytes.get(self.at)? {
            b'{' => self.object(depth),
            b'[' => self.array(depth),
            b'"' => self.string(),
            b't' => self.word(b"true"),
            b'f' => self.word(b"false"),
            b'n' => self.word(b"null"),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    fn word(&mut self, word: &[u8]) -> Option<()> {
        let end = self.at + word.len();
        (self.bytes.get(self.at..end)? == word).then(|| self.at = end)
    }

    fn digits(&mut self) -> usize {
        let start = self.at;
        while matches!(self.bytes.get(self.at), Some(b'0'..=b'9')) {
            self.at += 1;
        }
        self.at - start
    }

    /// `-? (0 | [1-9][0-9]*) (\.[0-9]+)? ([eE][+-]?[0-9]+)?`
    fn number(&mut self) -> Option<()> {
        if self.bytes.get(self.at) == Some(&b'-') {
            self.at += 1;
        }
        match *self.bytes.get(self.at)? {
            b'0' => self.at += 1,
            b'1'..=b'9' => {
                self.digits();
            }
            _ => return None,
        }
        if self.bytes.get(self.at) == Some(&b'.') {
            self.at += 1;
            if self.digits() == 0 {
                return None;
            }
        }
        if matches!(self.bytes.get(self.at), Some(b'e' | b'E')) {
            self.at += 1;
            if matches!(self.bytes.get(self.at), Some(b'+' | b'-')) {
                self.at += 1;
            }
            if self.digits() == 0 {
                return None;
            }
        }
        Some(())
    }

    fn string(&mut self) -> Option<()> {
        self.at += 1;
        loop {
            // The run of ordinary bytes up to the next quote, backslash or control byte.
            let run = self.bytes.get(self.at..)?;
            self.at += run
                .iter()
                .position(|&b| b == b'"' || b == b'\\' || b < 0x20)
                .unwrap_or(run.len());
            match *self.bytes.get(self.at)? {
                b'"' => {
                    self.at += 1;
                    return Some(());
                }
                b'\\' => match *self.bytes.get(self.at + 1)? {
                    b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't' => self.at += 2,
                    b'u' => {
                        let hex = self.bytes.get(self.at + 2..self.at + 6)?;
                        if !hex.iter().all(u8::is_ascii_hexdigit) {
                            return None;
                        }
                        if matches!(hex[0], b'd' | b'D') {
                            self.d_escape()?;
                        } else {
                            self.at += 6;
                        }
                    }
                    _ => return None,
                },
                // The run stopped at a control byte.
                _ => return None,
            }
        }
    }

    /// The `\u` escape at `self.at` whose code starts with `d`, its hex digits checked: a surrogate
    /// half is read as the reader reads it (#7758), a high half followed by a low one as one
    /// character and a lone half of either kind left to the general route. Out of line, so the
    /// string walk of text with no such escape keeps its shape.
    #[cold]
    #[inline(never)]
    fn d_escape(&mut self) -> Option<()> {
        let hex = self.bytes.get(self.at + 2..self.at + 6)?;
        match surrogate_half(hex) {
            None => self.at += 6,
            Some(true) => {
                let low = self.bytes.get(self.at + 6..self.at + 12)?;
                if low[..2] != *b"\\u"
                    || !low[2..].iter().all(u8::is_ascii_hexdigit)
                    || surrogate_half(&low[2..]) != Some(false)
                {
                    return None;
                }
                self.at += 12;
            }
            Some(false) => return None,
        }
        Some(())
    }

    fn array(&mut self, depth: usize) -> Option<()> {
        if depth >= PLAIN_END_MAX_DEPTH {
            return None;
        }
        self.at += 1;
        self.space();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Some(());
        }
        loop {
            self.space();
            self.value(depth + 1)?;
            self.space();
            match *self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    return Some(());
                }
                _ => return None,
            }
        }
    }

    fn object(&mut self, depth: usize) -> Option<()> {
        if depth >= PLAIN_END_MAX_DEPTH {
            return None;
        }
        self.at += 1;
        self.space();
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            return Some(());
        }
        loop {
            self.space();
            if self.bytes.get(self.at) != Some(&b'"') {
                return None;
            }
            self.string()?;
            self.space();
            if self.bytes.get(self.at) != Some(&b':') {
                return None;
            }
            self.at += 1;
            self.space();
            self.value(depth + 1)?;
            self.space();
            match *self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    return Some(());
                }
                _ => return None,
            }
        }
    }
}

/// How many members `value` has if it is an object, for [`SiblingShape`].
#[inline]
fn object_len(value: &OwnedValue) -> Option<usize> {
    match value {
        OwnedValue::Object(map) => Some(map.len()),
        _ => None,
    }
}

struct Reader<'a> {
    /// The text as a `&str` when the caller has one (slices are then cut on the checked
    /// boundaries); `None` for bytes of a document, whose slices are validated as they are cut.
    text: Option<&'a str>,
    bytes: &'a [u8],
    at: usize,
    /// The values and keys read so far: the nodes a semi-index holds for them.
    nodes: usize,
    /// Reusable element stack for arrays of 3+ elements (#8568): nested arrays slice their tail
    /// out into an exact-sized [`ArrayVec`] at `]` without per-array `Vec` growth reallocs or
    /// power-of-two capacity slack.
    scratch: Vec<OwnedValue>,
    /// Whether the reader is currently inside an enclosing array. Only an outermost large array
    /// may take `scratch` directly as an external block without copying.
    in_array: bool,
}

impl<'a> Reader<'a> {
    /// `bytes[from..to]` as text; `None` where it is not (a split character, or invalid UTF-8
    /// in a document read from bytes).
    #[inline]
    fn slice(&self, from: usize, to: usize) -> Option<&'a str> {
        match self.text {
            Some(text) => text.get(from..to),
            None => core::str::from_utf8(self.bytes.get(from..to)?).ok(),
        }
    }

    #[inline]
    fn space(&mut self) {
        while matches!(self.bytes.get(self.at), Some(b' ' | b'\t' | b'\n' | b'\r')) {
            self.at += 1;
        }
    }

    #[inline]
    fn eat(&mut self, byte: u8) -> Option<()> {
        (*self.bytes.get(self.at)? == byte).then(|| self.at += 1)
    }

    fn value(&mut self, depth: usize) -> Option<OwnedValue> {
        self.value_sized(depth, 0, None)
    }

    /// [`value`](Self::value), with room for `capacity` members if it is an object (the
    /// walk's sibling sizing, #5594), and sharing the keys it repeats of `prev`, the value read
    /// just before it in the same place (the previous element, or the same member of the
    /// previous record), when both are objects (#7260).
    fn value_sized(
        &mut self,
        depth: usize,
        capacity: usize,
        prev: Option<&mut OwnedValue>,
    ) -> Option<OwnedValue> {
        self.nodes += 1;
        if depth >= MAX_DEPTH {
            return None;
        }
        match *self.bytes.get(self.at)? {
            b'{' => {
                let prev = match prev {
                    Some(OwnedValue::Object(map)) => Some(map),
                    _ => None,
                };
                self.object(depth, capacity, prev)
            }
            b'[' => self.array(depth),
            b'"' => self.string().map(OwnedValue::String),
            b't' => self.literal(b"true", OwnedValue::Bool(true)),
            b'f' => self.literal(b"false", OwnedValue::Bool(false)),
            b'n' => self.literal(b"null", OwnedValue::Null),
            b'-' | b'0'..=b'9' => self.number(),
            _ => None,
        }
    }

    /// The key at `self.at` when it is the text of `prev`'s key at `pos`, as a handle sharing
    /// that key's storage, with the reader moved past it; `None` (the reader where it was)
    /// otherwise, for [`string`](Self::string) to read (#7260).
    ///
    /// Byte equality with the decoded key is the decoded equality only for a key with no quote,
    /// backslash or control byte, whose text is the key itself between quotes; any other key
    /// takes the plain read. A record keeps its keys' order far more often than not, so the
    /// previous record's key at the same position is the one to try.
    fn sibling_key(&mut self, prev: &mut ObjectMap, pos: usize) -> Option<SharableString> {
        let close = {
            let key = prev.key_at(pos)?.as_bytes();
            if key.iter().any(|&b| b == b'"' || b == b'\\' || b < 0x20) {
                return None;
            }
            let open = self.at + 1;
            let close = open + key.len();
            if self.bytes.get(open..close)? != key || self.bytes.get(close) != Some(&b'"') {
                return None;
            }
            close
        };
        let key = prev.share_key(pos)?;
        self.at = close + 1;
        Some(key)
    }

    /// The keyword, and not a longer token that starts with it (`nullx`, `true1`).
    fn literal(&mut self, word: &[u8], value: OwnedValue) -> Option<OwnedValue> {
        let end = self.at + word.len();
        if self.bytes.get(self.at..end)? != word {
            return None;
        }
        if self
            .bytes
            .get(end)
            .is_some_and(|b| !matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b',' | b']' | b'}'))
        {
            return None;
        }
        self.at = end;
        Some(value)
    }

    #[inline]
    fn number(&mut self) -> Option<OwnedValue> {
        let start = self.at;
        let bytes = self.bytes;
        let len = bytes.len();
        let mut p = start;
        let neg = if p < len && bytes[p] == b'-' {
            p += 1;
            true
        } else {
            false
        };
        if p < len {
            let first = bytes[p];
            if first == b'0' && !neg {
                // Single `0` not followed by digit / `.` / `e` / `E` / `-` / `+`.
                let next = bytes.get(p + 1).copied();
                if !matches!(next, Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'-' | b'+')) {
                    self.at = p + 1;
                    return Some(OwnedValue::NumberLiteral(
                        NumberRepr::Int(0),
                        SharableLiteral::from("0"),
                    ));
                }
            } else if first.is_ascii_digit() && first != b'0' {
                // Fast single-pass decimal integer up to 15 digits (< 10^15 < 2^53).
                // Preserves `OwnedValue::NumberLiteral` spelling inline (<=14 bytes zero-alloc)
                // so document-literal identity and comparison match `from_number_literal` exactly.
                let mut acc = u64::from(first - b'0');
                let mut q = p + 1;
                let limit = (p + 15).min(len);
                while q < limit {
                    let d = bytes[q].wrapping_sub(b'0');
                    if d <= 9 {
                        acc = acc * 10 + u64::from(d);
                        q += 1;
                    } else {
                        break;
                    }
                }
                let next = bytes.get(q).copied();
                if !matches!(next, Some(b'0'..=b'9' | b'.' | b'e' | b'E' | b'-' | b'+')) {
                    self.at = q;
                    let val = if neg { -(acc as i64) } else { acc as i64 };
                    return Some(OwnedValue::NumberLiteral(
                        NumberRepr::Int(val),
                        SharableLiteral::from(self.slice(start, q)?),
                    ));
                }
            }
        }
        let mut end = start;
        while matches!(
            self.bytes.get(end),
            Some(b'0'..=b'9' | b'-' | b'+' | b'.' | b'e' | b'E')
        ) {
            end += 1;
        }
        let token = &self.bytes[start..end];
        // Strict RFC 8259 only: jq's leniencies (`007`, `+1`, `.5`) are the general route's.
        if !crate::json::validate::is_valid_number(token) {
            return None;
        }
        self.at = end;
        Some(OwnedValue::from_number_literal::<JqSemantics>(
            self.slice(start, end)?,
        ))
    }

    /// A string with no escape but the single-character ones and `\u` of a non-surrogate; a raw
    /// control byte or anything else is the general route's.
    fn string(&mut self) -> Option<SharableString> {
        self.at += 1;
        let start = self.at;
        // The common string has no escape: one SWAR scan for the closing quote.
        let rel = find_string_special(self.bytes.get(start..)?)?;
        let mut at = start + rel;
        match self.bytes[at] {
            b'"' => {
                self.at = at + 1;
                return self.slice(start, at).map(SharableString::from);
            }
            b'\\' => {}
            _ => return None,
        }
        let mut out = String::from(self.slice(start, at)?);
        loop {
            match *self.bytes.get(at)? {
                b'"' => {
                    self.at = at + 1;
                    return Some(SharableString::from(out));
                }
                b'\\' => {
                    let escaped = match *self.bytes.get(at + 1)? {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\u{8}',
                        b'f' => '\u{c}',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let unit = parse_hex4(self.bytes.get(at + 2..at + 6)?)?;
                            if (0xd800..0xdc00).contains(&unit) {
                                // A high half must be followed by a low half; a lone one is the
                                // general route's (it words the refusal).
                                if self.bytes.get(at + 6..at + 8)? != b"\\u" {
                                    return None;
                                }
                                let low = parse_hex4(self.bytes.get(at + 8..at + 12)?)?;
                                if !(0xdc00..0xe000).contains(&low) {
                                    return None;
                                }
                                let c = char::from_u32(
                                    0x1_0000 + ((unit - 0xd800) << 10) + (low - 0xdc00),
                                )?;
                                out.push(c);
                                at += 12;
                                continue;
                            }
                            // A lone low half is not a character: char::from_u32 declines it.
                            let c = char::from_u32(unit)?;
                            out.push(c);
                            at += 6;
                            continue;
                        }
                        _ => return None,
                    };
                    out.push(escaped);
                    at += 2;
                }
                0..=0x1f => return None,
                _ => {
                    // SWAR scan to the next quote, backslash, or control byte.
                    let run = at;
                    let delta = find_string_special(self.bytes.get(run..)?)?;
                    at = run + delta;
                    out.push_str(self.slice(run, at)?);
                }
            }
        }
    }

    fn array(&mut self, depth: usize) -> Option<OwnedValue> {
        self.at += 1;
        self.space();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Some(OwnedValue::array());
        }
        let was_in_array = self.in_array;
        self.in_array = true;
        // Fast path for 1- and 2-element arrays (#8568): build an exact block straight from stack
        // locals without touching `self.scratch`, avoiding both pow2 slack and scratch allocs for
        // small single-document reads (`fromjson`, small `"tags"` arrays, `[i, i+1]` pairs).
        let mut first = self.value(depth + 1)?;
        self.space();
        match *self.bytes.get(self.at)? {
            b']' => {
                self.at += 1;
                self.in_array = was_in_array;
                return Some(OwnedValue::Array(ArrayVec::from_array([first])));
            }
            b',' => self.at += 1,
            _ => return None,
        }
        self.space();
        let second = self.value_sized(depth + 1, 0, Some(&mut first))?;
        self.space();
        match *self.bytes.get(self.at)? {
            b']' => {
                self.at += 1;
                self.in_array = was_in_array;
                return Some(OwnedValue::Array(ArrayVec::from_array([first, second])));
            }
            b',' => self.at += 1,
            _ => return None,
        }
        let out = self.array_many(depth, first, second, !was_in_array);
        self.in_array = was_in_array;
        out
    }

    /// Reads the remainder of an array with 3 or more elements onto `self.scratch`, then builds an
    /// exact-sized block from `scratch[start..]` at `]` (#8568).
    ///
    /// Keeps the most recent element in a local (`prev`) until the next element is read so
    /// `value_sized` can borrow `&mut prev` for sibling key sharing while mutating `self.scratch`.
    fn array_many(
        &mut self,
        depth: usize,
        first: OwnedValue,
        mut prev: OwnedValue,
        is_outer: bool,
    ) -> Option<OwnedValue> {
        let start = self.scratch.len();
        let mut siblings = SiblingShape::default();
        siblings.push(object_len(&first), 0);
        siblings.push(object_len(&prev), 0);
        self.scratch.push(first);
        loop {
            self.space();
            let capacity = siblings.capacity();
            let item = self.value_sized(depth + 1, capacity, Some(&mut prev))?;
            siblings.push(object_len(&item), capacity);
            self.scratch.push(prev);
            prev = item;
            self.space();
            match *self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    self.scratch.push(prev);
                    let len = self.scratch.len() - start;
                    // For a large outermost array whose scratch buffer is not over-allocated by a
                    // giant inner array, hand `scratch` over as an external block without copying,
                    // avoiding a transient 2x peak RSS spike on large flat/outer arrays.
                    if is_outer
                        && len.saturating_mul(core::mem::size_of::<OwnedValue>())
                            >= ARRAY_EXTERNAL_MIN_BYTES
                        && self.scratch.capacity() <= len.saturating_mul(2)
                    {
                        debug_assert_eq!(start, 0);
                        return Some(OwnedValue::array_from(core::mem::take(&mut self.scratch)));
                    }
                    return Some(OwnedValue::array_from_tail(&mut self.scratch, start));
                }
                _ => return None,
            }
        }
    }

    /// Stream a plain RFC 8259 JSON array of arrays (or `null` rows) directly into its transposed
    /// columns (#8362). Declines (`None`) on any other row type, any syntax/decode issue, deep
    /// nesting, or ragged expansion past [`transpose_exceeds_cap`], leaving the general route to
    /// produce the exact jq result or error.
    fn transpose_array(&mut self, subtree_nodes: usize) -> Option<OwnedValue> {
        self.nodes += 1;
        if *self.bytes.get(self.at)? != b'[' {
            return None;
        }
        self.at += 1;
        self.space();
        if self.bytes.get(self.at) == Some(&b']') {
            self.at += 1;
            return Some(OwnedValue::array());
        }
        let mut columns: Vec<Vec<OwnedValue>> = Vec::new();
        let mut row_count = 0usize;
        let mut held = 0usize;
        let mut uniform_nodes = 0usize;
        let mut uniform_width = 0usize;
        let mut uniform = true;
        let mut presized = false;
        loop {
            self.space();
            let row_idx = row_count;
            let next_row_count = row_idx + 1;
            let row_nodes_before = self.nodes;
            let mut col_idx = 0usize;
            match *self.bytes.get(self.at)? {
                b'n' => {
                    self.nodes += 1;
                    self.literal(b"null", OwnedValue::Null)?;
                }
                b'[' => {
                    self.nodes += 1;
                    self.at += 1;
                    self.space();
                    if self.bytes.get(self.at) == Some(&b']') {
                        self.at += 1;
                    } else {
                        loop {
                            self.space();
                            let prev = columns.get_mut(col_idx).and_then(|c| c.last_mut());
                            let cap = prev.as_deref().and_then(object_len).unwrap_or(0);
                            // Outer array is depth 0, row array is depth 1, element is depth 2.
                            let elem = self.value_sized(2, cap, prev)?;
                            held = held.saturating_add(1);
                            if col_idx == columns.len() {
                                if transpose_exceeds_cap(col_idx + 1, next_row_count, held) {
                                    return None;
                                }
                                let mut col = Vec::new();
                                col.try_reserve(next_row_count).ok()?;
                                col.resize(row_idx, OwnedValue::Null);
                                col.push(elem);
                                columns.push(col);
                            } else {
                                columns[col_idx].push(elem);
                            }
                            col_idx += 1;
                            self.space();
                            match *self.bytes.get(self.at)? {
                                b',' => self.at += 1,
                                b']' => {
                                    self.at += 1;
                                    break;
                                }
                                _ => return None,
                            }
                        }
                    }
                }
                _ => return None,
            }
            row_count = next_row_count;
            if transpose_exceeds_cap(columns.len(), row_count, held) {
                return None;
            }
            if col_idx < columns.len() {
                for col in &mut columns[col_idx..] {
                    col.push(OwnedValue::Null);
                }
            }
            let row_nodes = self.nodes - row_nodes_before;
            if row_count == 1 {
                uniform_nodes = row_nodes;
                uniform_width = col_idx;
            } else if uniform && !presized {
                if row_nodes != uniform_nodes || col_idx != uniform_width {
                    uniform = false;
                } else if row_count == UNIFORM_PROBE_ROWS
                    && uniform_width > 0
                    && uniform_nodes > uniform_width
                {
                    let est_rows = subtree_nodes / uniform_nodes;
                    if est_rows > row_count {
                        let extra = est_rows - row_count;
                        for col in &mut columns {
                            col.try_reserve_exact(extra).ok()?;
                        }
                        presized = true;
                    }
                }
            }
            self.space();
            match *self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b']' => {
                    self.at += 1;
                    break;
                }
                _ => return None,
            }
        }
        debug_assert!(!transpose_exceeds_cap(columns.len(), row_count, held));
        if presized {
            for col in &mut columns {
                if col.capacity() > row_count.saturating_mul(2) {
                    col.shrink_to_fit();
                }
            }
        }
        let out: Vec<OwnedValue> = columns.into_iter().map(OwnedValue::array_from).collect();
        Some(OwnedValue::array_from(out))
    }

    fn object(
        &mut self,
        depth: usize,
        capacity: usize,
        mut prev: Option<&mut ObjectMap>,
    ) -> Option<OwnedValue> {
        self.at += 1;
        self.space();
        let mut members = ObjectBuilder::<OwnedValue>::with_capacity(capacity);
        if self.bytes.get(self.at) == Some(&b'}') {
            self.at += 1;
            return Some(OwnedValue::Object(members.finish()));
        }
        let mut all_matched_prev = prev.as_deref().is_some_and(|p| !p.has_shadows());
        let mut count = 0usize;
        loop {
            self.space();
            if *self.bytes.get(self.at)? != b'"' {
                return None;
            }
            // The same key at the same position of the previous record: share its storage.
            let shared = match prev.as_deref_mut() {
                Some(prev) => self.sibling_key(prev, count),
                None => None,
            };
            let repeats = shared.is_some();
            if !repeats {
                all_matched_prev = false;
            }
            let key = match shared {
                Some(key) => key,
                None => self.string()?,
            };
            self.nodes += 1;
            self.space();
            self.eat(b':')?;
            self.space();
            // Its value's own sibling is the previous record's value for the same key.
            let value = match prev.as_deref_mut() {
                Some(prev) if repeats => {
                    // `prev` is a record this reader built in jq mode, so its `extra` is `None`:
                    // `push_shared::<JqSemantics>` never makes a shadow and nothing here attaches
                    // a source handle (I4), so there is nothing to clear (#8913).
                    let sibling = prev.get_index_mut_unsourced(count).map(|(_, v)| v);
                    self.value_sized(depth + 1, 0, sibling)?
                }
                _ => self.value(depth + 1)?,
            };
            if all_matched_prev {
                members.push_shared_unique(key, value);
            } else {
                members.push_shared::<JqSemantics>(key, value);
            }
            count += 1;
            self.space();
            match *self.bytes.get(self.at)? {
                b',' => self.at += 1,
                b'}' => {
                    self.at += 1;
                    // A repeated key collapsed: jq's rule for it is the general route's.
                    return (members.map().len() == count)
                        .then(|| OwnedValue::Object(members.finish()));
                }
                _ => return None,
            }
        }
    }
}

#[cfg(test)]
mod tests;
