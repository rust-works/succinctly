//! The two JSON string-escaping conventions, each defined exactly once.
//!
//! `jq` and `mikefarah/yq` disagree about which characters a JSON string must
//! escape, so succinctly needs both — but it needs each of them *once*. This
//! module is that single definition; every writer in the crate and in the CLI
//! routes here rather than open-coding a `match` over `char`.
//!
//! See [`write_json_body_jq`] for the control-character table both
//! conventions are pinned to, [`write_json_body_yq`] for yq's one addition
//! beyond it (U+2028/U+2029, #1982), and
//! `conventions_differ_at_exactly_five_code_points` in this module's tests
//! for the assertion that keeps all five from drifting apart again (#385,
//! #1982).

#[cfg(not(test))]
use alloc::string::String;

use core::fmt::Write;

use crate::util::simd::escape::{find_json_escape, find_json_escape_jq};

/// Lowercase hex digits, for the `\u00xx` forms.
const HEX: &[u8; 16] = b"0123456789abcdef";

/// Write `\u00xx` for a byte in `0x00..=0xff`.
#[inline]
fn write_short_u_escape<W: Write>(out: &mut W, b: u8) -> core::fmt::Result {
    let buf = [
        b'\\',
        b'u',
        b'0',
        b'0',
        HEX[(b >> 4) as usize],
        HEX[(b & 0xf) as usize],
    ];
    out.write_str(core::str::from_utf8(&buf).unwrap_or(""))
}

/// Write `\uXXXX`, or a surrogate pair for a code point above the BMP.
#[inline]
fn write_u_escape<W: Write>(out: &mut W, c: char) -> core::fmt::Result {
    let cp = c as u32;
    if cp <= 0xFFFF {
        write_bmp_u_escape(out, cp)
    } else {
        let adjusted = cp - 0x10000;
        write_bmp_u_escape(out, 0xD800 + (adjusted >> 10))?;
        write_bmp_u_escape(out, 0xDC00 + (adjusted & 0x3FF))
    }
}

/// Write `\uXXXX` for a value that fits the BMP.
#[inline]
fn write_bmp_u_escape<W: Write>(out: &mut W, cp: u32) -> core::fmt::Result {
    let buf = [
        b'\\',
        b'u',
        HEX[((cp >> 12) & 0xF) as usize],
        HEX[((cp >> 8) & 0xF) as usize],
        HEX[((cp >> 4) & 0xF) as usize],
        HEX[(cp & 0xF) as usize],
    ];
    out.write_str(core::str::from_utf8(&buf).unwrap_or(""))
}

/// Escape `s` into `out` as a JSON string **body** — no surrounding quotes —
/// using jq's convention.
///
/// Pinned against `jq-1.7.1`; the `yq` column is what `mikefarah/yq` emits and
/// what the `tests/data/yq-golden` fixtures hold.
///
/// | character            | jq             | yq             |
/// |----------------------|----------------|----------------|
/// | `"` `\`              | `\"` `\\`      | `\"` `\\`      |
/// | `0x08` `0x0c`        | `\b` `\f`      | `` `` |
/// | `0x09` `0x0a` `0x0d` | `\t` `\n` `\r` | `\t` `\n` `\r` |
/// | other `< 0x20`       | `\u00xx`       | `\u00xx`       |
/// | `0x7f` (DEL)         | ``       | raw            |
/// | `0x80..=0x9f` (C1)   | raw            | raw            |
/// | other non-ASCII      | raw            | raw            |
///
/// The two conventions therefore differ at exactly three code points within
/// this control-character table: `0x08`, `0x0c` and `0x7f`. Two more lie
/// outside it entirely -- U+2028/U+2029, yq's own addition documented on
/// [`write_json_body_yq`] (#1982) -- for five differences in total, per
/// `conventions_differ_at_exactly_five_code_points`.
///
/// The C1 row is the one that cost a bug (#385): `char::is_control()` is true
/// for U+0080–U+009F, so branching on it escapes characters JSON does not
/// require escaping and jq does not escape. RFC 8259 only mandates escaping
/// below U+0020; jq escapes DEL as well, which is why the predicate here is
/// `< 0x20 || == 0x7f` rather than either `is_control()` or a bare `< 0x20`.
pub fn write_json_body_jq<W: Write>(out: &mut W, s: &str) -> core::fmt::Result {
    // Every byte jq escapes (`"`, `\`, `< 0x20`, `0x7f`) is ASCII, so a hit is
    // always a `char` boundary and safe spans between hits are copied whole via
    // `find_json_escape_jq` (SIMD for >= 16 bytes, scalar for short strings).
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    while i < len {
        let escape_pos = find_json_escape_jq(bytes, i);
        if i < escape_pos {
            out.write_str(&s[i..escape_pos])?;
        }
        i = escape_pos;
        if i < len {
            let b = bytes[i];
            debug_assert!(
                b < 0x80,
                "an escaped byte must be ASCII to sit on a char boundary"
            );
            match b {
                b'"' => out.write_str("\\\"")?,
                b'\\' => out.write_str("\\\\")?,
                0x08 => out.write_str("\\b")?,
                0x0c => out.write_str("\\f")?,
                b'\n' => out.write_str("\\n")?,
                b'\r' => out.write_str("\\r")?,
                b'\t' => out.write_str("\\t")?,
                b => write_short_u_escape(out, b)?,
            }
            i += 1;
        }
    }
    Ok(())
}

/// Whether [`write_json_body_jq`] escapes `b`: `"`, `\`, C0 controls, and DEL.
#[cfg(test)]
#[inline]
const fn is_jq_escaped_byte(b: u8) -> bool {
    b == b'"' || b == b'\\' || is_jq_escaped_control_byte(b)
}

/// The control bytes jq escapes: C0 and DEL.
#[cfg(test)]
#[inline]
const fn is_jq_escaped_control_byte(b: u8) -> bool {
    b < 0x20 || b == 0x7f
}

/// [`write_json_body_jq`], plus `\uXXXX` for every non-ASCII character — jq's
/// `--ascii-output` (`-a`) mode.
pub fn write_json_body_jq_ascii<W: Write>(out: &mut W, s: &str) -> core::fmt::Result {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut start = 0;
    let mut i = 0;
    while i < len {
        // 8-byte SWAR skip over runs of plain printable ASCII (`0x20..=0x7e`,
        // excluding `"` and `\`).
        while i + 8 <= len {
            let w = u64::from_le_bytes(bytes[i..i + 8].try_into().unwrap());
            // High bit catches >= 0x80; adding 0x01 catches 0x7f (sets high bit);
            // subtracting 0x20 catches < 0x20 (sets high bit when high bit was 0).
            let non_ascii_or_del =
                (w | w.wrapping_add(0x0101_0101_0101_0101)) & 0x8080_8080_8080_8080;
            let ctrl = w.wrapping_sub(0x2020_2020_2020_2020) & !w & 0x8080_8080_8080_8080;
            let q = w ^ 0x2222_2222_2222_2222;
            let quote = q.wrapping_sub(0x0101_0101_0101_0101) & !q & 0x8080_8080_8080_8080;
            let bs = w ^ 0x5c5c_5c5c_5c5c_5c5c;
            let backslash = bs.wrapping_sub(0x0101_0101_0101_0101) & !bs & 0x8080_8080_8080_8080;
            let special = non_ascii_or_del | ctrl | quote | backslash;
            if special != 0 {
                i += (special.trailing_zeros() >> 3) as usize;
                break;
            }
            i += 8;
        }
        if i >= len {
            break;
        }
        let b = bytes[i];
        if (0x20..0x7f).contains(&b) && b != b'"' && b != b'\\' {
            i += 1;
            continue;
        }
        if start < i {
            out.write_str(&s[start..i])?;
        }
        if b < 0x80 {
            match b {
                b'"' => out.write_str("\\\"")?,
                b'\\' => out.write_str("\\\\")?,
                0x08 => out.write_str("\\b")?,
                0x0c => out.write_str("\\f")?,
                b'\n' => out.write_str("\\n")?,
                b'\r' => out.write_str("\\r")?,
                b'\t' => out.write_str("\\t")?,
                b => write_short_u_escape(out, b)?,
            }
            i += 1;
        } else {
            let c = s[i..].chars().next().expect("valid UTF-8 at char boundary");
            write_u_escape(out, c)?;
            i += c.len_utf8();
        }
        start = i;
    }
    if start < len {
        out.write_str(&s[start..])?;
    }
    Ok(())
}

/// Escape `s` into `out` as a JSON string **body** — no surrounding quotes —
/// using yq's convention: no `\b`/`\f` short forms, and DEL left raw. See
/// [`write_json_body_jq`] for the full table.
///
/// This is the hot path for `syq -o json`, so it keeps the SIMD escape scan
/// (O3, #87): [`find_json_escape`] looks for `"`, `\` and `< 0x20`, which is
/// exactly yq's escape set, and everything between two hits is copied as one
/// span.
///
/// U+2028/U+2029 (line/paragraph separator) are yq's one addition beyond
/// that set (#1982) — confirmed live against `mikefarah/yq` v4.53.3 that it
/// always escapes them to `\u2028`/`\u2029` in JSON output, regardless of
/// source (a YAML `\L`/`\P` escape, a raw UTF-8 byte in a quoted scalar, or
/// one already present in JSON input); real jq leaves both raw, so
/// [`write_json_body_jq`] is untouched. Each is a 3-byte UTF-8 sequence
/// (`E2 80 A8`/`E2 80 A9`), so neither can trip `find_json_escape`'s
/// single-byte scan (every one of `"`, `\`, `< 0x20` is a distinct byte
/// value, and both separators' bytes are all `>= 0x80`) — a span the scan
/// reports as escape-free is copied here byte for byte, so it still needs
/// its own check. Gated on a cheap `contains(0xE2)` byte-existence probe,
/// run once per string (#2663; per span it charged a string with many escapes
/// -- a block scalar's every line -- one call per span): only the lead byte
/// both separators share with a broad swath of otherwise-ordinary non-ASCII
/// text (curly quotes, em dash, bullets, ...), so almost every string skips
/// the separator walk entirely, and the two-hit case this exists for is rare
/// enough in real documents that paying for it with a linear scan (rather
/// than widening the shared SIMD scanner every caller of `find_json_escape`
/// pays for) is the right trade.
pub fn write_json_body_yq<W: Write>(out: &mut W, s: &str) -> core::fmt::Result {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut i = 0;
    // One probe per string, not per span: a string with escapes in it (a block
    // scalar's every line) is many short spans, and a span-by-span probe
    // charged each of them a call (#2663).
    let may_hold_separator = bytes.contains(&0xE2);

    while i < len {
        let escape_pos = find_json_escape(bytes, i);

        if i < escape_pos {
            if may_hold_separator {
                write_yq_span_escaping_separators(out, &s[i..escape_pos])?;
            } else {
                out.write_str(&s[i..escape_pos])?;
            }
        }

        i = escape_pos;

        if i < len {
            let b = bytes[i];
            match b {
                b'"' => out.write_str("\\\"")?,
                b'\\' => out.write_str("\\\\")?,
                b'\n' => out.write_str("\\n")?,
                b'\r' => out.write_str("\\r")?,
                b'\t' => out.write_str("\\t")?,
                // `find_json_escape` only stops on the three cases above and on
                // `< 0x20`, so nothing else can reach here.
                b => write_short_u_escape(out, b)?,
            }
            i += 1;
        }
    }

    Ok(())
}

/// Write a span of a string [`write_json_body_yq`] has found to hold an `0xE2`
/// byte, which already holds none of `"`, `\` or a `< 0x20` control -- so the
/// only thing left to check is U+2028/U+2029 (see that function's own doc
/// comment). The probe is byte-level (not `char`), which is sound: UTF-8
/// guarantees no other code point's encoding contains the standalone byte
/// `0xE2` in a position that would false-positive this into the slow path
/// incorrectly escaping something -- the walk below only ever matches the two
/// exact code points, so a same-byte false trigger (e.g. U+2014 em dash,
/// U+2022 bullet) just costs an extra linear pass, never a wrong escape.
#[inline]
fn write_yq_span_escaping_separators<W: Write>(out: &mut W, span: &str) -> core::fmt::Result {
    let bytes = span.as_bytes();
    // Most strings holding an `0xE2` byte hold none of the two separators
    // (curly quotes, arrows, CJK punctuation), so copy the text between hits
    // as spans rather than writing it a `char` at a time (#2663). `0xE2` is a
    // lead byte, never a continuation byte, so every `i` below is a char
    // boundary.
    let mut start = 0;
    let mut i = 0;
    while let Some(hit) = bytes[i..].iter().position(|&b| b == 0xE2) {
        i += hit;
        match bytes.get(i + 1..i + 3) {
            Some([0x80, last @ (0xA8 | 0xA9)]) => {
                out.write_str(&span[start..i])?;
                out.write_str(if *last == 0xA8 { "\\u2028" } else { "\\u2029" })?;
                i += 3;
                start = i;
            }
            _ => i += 1,
        }
    }
    out.write_str(&span[start..])
}

/// Write `span` -- text a caller has already split at every `"`, `\` and
/// `< 0x20` byte -- with U+2028/U+2029 escaped, as [`write_json_body_yq`] does
/// for the spans it finds itself. For the YAML quoted-scalar transcoders, which
/// copy the stretches between YAML escapes and line folds verbatim and so never
/// pass through that function's scan (#2663).
#[inline]
pub(crate) fn write_json_span_yq<W: Write>(out: &mut W, span: &str) -> core::fmt::Result {
    if span.as_bytes().contains(&0xE2) {
        write_yq_span_escaping_separators(out, span)
    } else {
        out.write_str(span)
    }
}

/// [`write_json_body_yq`], plus `\uXXXX` for every non-ASCII character — yq's
/// ASCII output mode.
///
/// Non-ASCII means this cannot copy spans the way [`write_json_body_yq`] does,
/// so it walks `char`s; ASCII output is not a hot path.
pub fn write_json_body_yq_ascii<W: Write>(out: &mut W, s: &str) -> core::fmt::Result {
    for c in s.chars() {
        match c {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            '\n' => out.write_str("\\n")?,
            '\r' => out.write_str("\\r")?,
            '\t' => out.write_str("\\t")?,
            c if (c as u32) < 0x20 => write_short_u_escape(out, c as u8)?,
            c if !c.is_ascii() => write_u_escape(out, c)?,
            c => out.write_char(c)?,
        }
    }
    Ok(())
}

/// The controls jq escapes as `\u00xx` once the short forms are taken: C0 minus
/// `\b \f \n \r \t`, plus DEL. Deliberately **not** `char::is_control()`, which
/// also covers C1 — see [`write_json_body_jq`].
#[cfg(test)]
#[inline]
const fn is_jq_escaped_control(c: char) -> bool {
    c.is_ascii() && is_jq_escaped_control_byte(c as u8)
}

/// Run one of this module's body writers into a fresh `String`.
///
/// The writers are generic over [`core::fmt::Write`], which is what lets the
/// streaming callers avoid an allocation; this is the convenience for callers
/// that are building a `String` anyway.
///
/// ```
/// use succinctly::jq::escape::{escape_json_body, write_json_body_jq};
/// assert_eq!(escape_json_body(write_json_body_jq, "a\u{8}b"), "a\\bb");
/// ```
pub fn escape_json_body(write: fn(&mut String, &str) -> core::fmt::Result, s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    // Writing into a `String` is infallible.
    let _ = write(&mut out, s);
    out
}

/// A [`Write`] adapter that rewrites non-ASCII characters as `\uXXXX` escapes.
///
/// Surrogate-paired above the BMP, the same convention
/// [`write_json_body_yq_ascii`] applies inside a string body; every ASCII byte
/// passes through untouched.
///
/// This is `--ascii-output` for a *streamed* JSON document (#1700), applied to
/// the finished character stream rather than inside the string writers. That
/// is sound because of a property of JSON itself, not of any particular
/// writer: **outside a string literal, JSON's grammar admits only ASCII** —
/// structural punctuation, digits, `true`/`false`/`null`, whitespace — and
/// every escape sequence a writer emits is ASCII too. So every non-ASCII
/// character in a well-formed JSON stream is content inside a string body,
/// which is exactly the set `--ascii-output` has to escape, and escaping at
/// the sink cannot reach anything else.
///
/// Two consequences worth naming:
///
/// - It is **idempotent**. Output that is already all-ASCII — the DOM path's
///   `format_json` with `ascii: true`, say — passes through byte-for-byte, so
///   wrapping a sink that some values reach by another route is harmless.
/// - It composes with any downstream stage that is itself ASCII, ANSI color
///   codes included.
///
/// Deliberately **not** an `ascii: bool` threaded through the M2 streamers,
/// which is the fix direction #1700 itself first proposed. String bytes reach
/// the sink from three independent writers — `stream_json_string` and the two
/// `stream_transcode_*_quoted_to_json` scalar transcoders, the latter pair
/// carrying ~15 inline write sites each — behind a deeper stack of call paths
/// (`stream_json_value`, `stream_json_sequence`, `stream_resolved_scalar_as_json`,
/// the mapping-key arm) that would each have to carry the flag. A flag missed
/// at any one of them is a silently wrong document. The grammar argument above
/// covers all of them at once, and leaves `stream_json_string`'s hot SIMD scan
/// untouched — #965 measured that scan's inlining as worth up to 14%, and this
/// adapter only exists on the `--ascii-output` branch, so the default path is
/// compiled exactly as before.
///
/// ```
/// use core::fmt::Write;
/// use succinctly::jq::escape::AsciiEscapeWriter;
///
/// let mut out = String::new();
/// AsciiEscapeWriter::new(&mut out).write_str("{\"k\":\"héllo 😀\"}").unwrap();
/// // Structure and ASCII content pass through untouched; the two content
/// // characters are escaped, the astral one as a surrogate pair.
/// assert_eq!(out, r#"{"k":"h\u00e9llo \ud83d\ude00"}"#);
/// ```
pub struct AsciiEscapeWriter<'a, W> {
    inner: &'a mut W,
}

impl<'a, W: Write> AsciiEscapeWriter<'a, W> {
    /// Wrap `inner`, escaping every non-ASCII character written through it.
    pub fn new(inner: &'a mut W) -> Self {
        Self { inner }
    }

    /// Reborrow the wrapped writer directly, bypassing this wrapper's own
    /// ASCII-escaping `Write` impl -- for a caller that needs one of the
    /// inner writer's own non-`Write`-trait methods (`succinctly yq`'s
    /// `ColorSink::write_result_terminator`, #1709), not a `write_str`
    /// call. Sound to bypass escaping for: every terminator this crate
    /// writes (`\0`, `\n`, or nothing) is already ASCII, so routing it
    /// through this wrapper would be a no-op anyway.
    pub fn inner_mut(&mut self) -> &mut W {
        self.inner
    }
}

impl<W: Write> Write for AsciiEscapeWriter<'_, W> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        let mut rest = s;
        // ASCII runs are forwarded whole; only a non-ASCII character costs a
        // decode. Use an 8-byte SWAR high-bit check for long ASCII runs.
        loop {
            let bytes = rest.as_bytes();
            let mut pos = 0usize;
            for chunk in bytes.chunks_exact(8) {
                let w = u64::from_le_bytes(chunk.try_into().unwrap());
                let hi = w & 0x8080_8080_8080_8080;
                if hi != 0 {
                    pos += (hi.trailing_zeros() >> 3) as usize;
                    break;
                }
                pos += 8;
            }
            while pos < bytes.len() && bytes[pos] < 0x80 {
                pos += 1;
            }
            if pos == bytes.len() {
                if !rest.is_empty() {
                    self.inner.write_str(rest)?;
                }
                return Ok(());
            }
            let (ascii, tail) = rest.split_at(pos);
            if !ascii.is_empty() {
                self.inner.write_str(ascii)?;
            }
            let Some(c) = tail.chars().next() else {
                return Ok(());
            };
            write_u_escape(self.inner, c)?;
            rest = &tail[c.len_utf8()..];
        }
    }

    /// The streamers write most structural characters one at a time, so the
    /// default `write_str`-via-stack-buffer route is worth skipping.
    fn write_char(&mut self, c: char) -> core::fmt::Result {
        if c.is_ascii() {
            self.inner.write_char(c)
        } else {
            write_u_escape(self.inner, c)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn jq(s: &str) -> String {
        let mut out = String::new();
        write_json_body_jq(&mut out, s).unwrap();
        out
    }

    fn jq_ascii(s: &str) -> String {
        let mut out = String::new();
        write_json_body_jq_ascii(&mut out, s).unwrap();
        out
    }

    fn yq(s: &str) -> String {
        let mut out = String::new();
        write_json_body_yq(&mut out, s).unwrap();
        out
    }

    fn yq_ascii(s: &str) -> String {
        let mut out = String::new();
        write_json_body_yq_ascii(&mut out, s).unwrap();
        out
    }

    /// Every code point the two conventions have to agree or disagree on:
    /// all of Latin-1 (C0, printable ASCII, DEL, C1, high Latin-1), a
    /// multi-byte BMP character, the two separators (#1982), and an astral
    /// one.
    fn corpus() -> Vec<char> {
        let mut cs: Vec<char> = (0u32..=0xFF).map(|c| char::from_u32(c).unwrap()).collect();
        cs.extend(['é', '\u{2028}', '\u{2029}', '😀']);
        cs
    }

    /// The whole point of the module: one predicate, two conventions, and a
    /// test that pins the delta. Asserting only that they *agree* would pass if
    /// both writers broke the same way, so this asserts the disagreement set
    /// exactly — and the next test asserts what each side renders there.
    ///
    /// Five, not three (#1982 added U+2028/U+2029 to yq's own table --
    /// confirmed live against `mikefarah/yq` v4.53.3 that it escapes both
    /// unconditionally in JSON output, where real jq leaves both raw).
    #[test]
    fn conventions_differ_at_exactly_five_code_points() {
        let mut differ: Vec<char> = Vec::new();
        for c in corpus() {
            let s = String::from(c);
            if jq(&s) != yq(&s) {
                differ.push(c);
            }
        }
        assert_eq!(
            differ,
            vec!['\u{8}', '\u{c}', '\u{7f}', '\u{2028}', '\u{2029}']
        );
    }

    #[test]
    fn all_five_differences_render_as_documented() {
        assert_eq!((jq("\u{8}"), yq("\u{8}")), ("\\b".into(), "\\u0008".into()));
        assert_eq!((jq("\u{c}"), yq("\u{c}")), ("\\f".into(), "\\u000c".into()));
        assert_eq!(
            (jq("\u{7f}"), yq("\u{7f}")),
            ("\\u007f".into(), "\u{7f}".into())
        );
        assert_eq!(
            (jq("\u{2028}"), yq("\u{2028}")),
            ("\u{2028}".into(), "\\u2028".into())
        );
        assert_eq!(
            (jq("\u{2029}"), yq("\u{2029}")),
            ("\u{2029}".into(), "\\u2029".into())
        );
    }

    /// Pinned against `jq-1.7.1`:
    ///
    /// ```console
    /// $ printf '"a\\u0001b\\u007fc\\u0085d\\u0008e\\u000cf"' | jq -r tojson
    /// "abc<C2 85>d\be\ff"
    /// ```
    #[test]
    fn jq_convention_matches_the_oracle() {
        assert_eq!(jq("a"), "a");
        assert_eq!(jq("say \"hi\""), "say \\\"hi\\\"");
        assert_eq!(jq("a\\b"), "a\\\\b");
        assert_eq!(jq("\u{8}\u{c}\n\r\t"), "\\b\\f\\n\\r\\t");
        // C0 without a short form.
        assert_eq!(
            jq("\u{0}\u{1}\u{b}\u{1b}\u{1f}"),
            "\\u0000\\u0001\\u000b\\u001b\\u001f"
        );
        // DEL is escaped; C1 is not.
        assert_eq!(jq("\u{7f}"), "\\u007f");
        assert_eq!(jq("\u{80}\u{85}\u{9f}"), "\u{80}\u{85}\u{9f}");
        // U+00A0 is past C1 and stays raw, as does everything else non-ASCII.
        assert_eq!(jq("\u{a0}café😀"), "\u{a0}café😀");
    }

    /// Pinned against `jq -a`, which escapes every non-ASCII character —
    /// including C1 — and uses surrogate pairs above the BMP.
    #[test]
    fn jq_ascii_convention_matches_the_oracle() {
        assert_eq!(jq_ascii("\u{8}\u{c}\n\r\t"), "\\b\\f\\n\\r\\t");
        assert_eq!(jq_ascii("\u{7f}"), "\\u007f");
        assert_eq!(jq_ascii("\u{85}"), "\\u0085");
        assert_eq!(jq_ascii("é"), "\\u00e9");
        assert_eq!(jq_ascii("\u{2028}"), "\\u2028");
        assert_eq!(jq_ascii("😀"), "\\ud83d\\ude00");
        assert_eq!(jq_ascii("plain"), "plain");
    }

    /// yq escapes only `"`, `\` and C0; DEL and C1 stay raw and backspace /
    /// form-feed take the long form.
    #[test]
    fn yq_convention_matches_mikefarah_yq() {
        assert_eq!(yq("\u{8}\u{c}"), "\\u0008\\u000c");
        assert_eq!(yq("\t\n\r"), "\\t\\n\\r");
        assert_eq!(yq("a\"\\b"), "a\\\"\\\\b");
        assert_eq!(yq("\u{0}\u{7}\u{b}\u{1b}"), "\\u0000\\u0007\\u000b\\u001b");
        assert_eq!(yq("\u{7f}"), "\u{7f}");
        assert_eq!(yq("\u{80}\u{85}\u{9f}"), "\u{80}\u{85}\u{9f}");
        assert_eq!(yq("café"), "café");
    }

    #[test]
    fn yq_ascii_convention_escapes_non_ascii() {
        assert_eq!(yq_ascii("\u{8}\u{c}"), "\\u0008\\u000c");
        assert_eq!(yq_ascii("\u{7f}"), "\u{7f}"); // DEL is ASCII, so it stays raw
        assert_eq!(yq_ascii("\u{85}"), "\\u0085");
        assert_eq!(yq_ascii("é"), "\\u00e9");
        assert_eq!(yq_ascii("😀"), "\\ud83d\\ude00");
    }

    /// The ASCII variants may only differ from their base convention on
    /// non-ASCII input — a check that the two pairs cannot drift either.
    #[test]
    fn ascii_variants_agree_with_their_base_on_ascii_input() {
        for c in corpus().into_iter().filter(char::is_ascii) {
            let s = String::from(c);
            assert_eq!(jq(&s), jq_ascii(&s), "jq/{c:?}");
            assert_eq!(yq(&s), yq_ascii(&s), "yq/{c:?}");
        }
    }

    /// The SIMD span-copying path in [`write_json_body_yq`] has to agree with
    /// the scalar walk for spans longer than a SIMD chunk, including when an
    /// escape lands on a chunk boundary.
    #[test]
    fn yq_span_copying_agrees_with_a_scalar_walk() {
        let scalar_ref = |s: &str| {
            let mut out = String::new();
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 => {
                        out.push_str("\\u00");
                        out.push(HEX[((c as u32) >> 4) as usize] as char);
                        out.push(HEX[((c as u32) & 0xf) as usize] as char);
                    }
                    c => out.push(c),
                }
            }
            out
        };

        for pad in 0..96usize {
            for needle in ['"', '\\', '\n', '\u{1}', '\u{7f}', 'é'] {
                let mut s = "a".repeat(pad);
                s.push(needle);
                s.push_str(&"b".repeat(pad));
                assert_eq!(yq(&s), scalar_ref(&s), "pad={pad} needle={needle:?}");
            }
        }
    }

    /// The separator scan copies the text between U+2028/U+2029 as spans (#2663)
    /// instead of walking it a `char` at a time, and must agree with that walk
    /// for every arrangement of separators, near-miss code points sharing their
    /// `0xE2` lead byte (`→`, `…`, U+2027, U+202A) and escapes, wherever they
    /// land against a SIMD chunk.
    #[test]
    fn separator_scan_agrees_with_a_char_walk_2663() {
        let char_walk = |s: &str| {
            let mut out = String::new();
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\n' => out.push_str("\\n"),
                    '\u{2028}' => out.push_str("\\u2028"),
                    '\u{2029}' => out.push_str("\\u2029"),
                    c => out.push(c),
                }
            }
            out
        };
        let pieces = [
            "", "a", "→", "…", "\u{2028}", "\u{2029}", "\u{2027}", "\u{202A}", "é", "😁", "\"",
            "\n", "\\",
        ];
        for a in pieces {
            for b in pieces {
                for c in pieces {
                    for d in pieces {
                        let s = format!("{a}{b}{c}{d}");
                        assert_eq!(yq(&s), char_walk(&s), "{s:?}");
                    }
                }
            }
        }
        for pad in 0..70usize {
            for sep in ["\u{2028}", "\u{2029}", "→"] {
                let s = format!("{}{sep}{}{sep}", "x".repeat(pad), "y".repeat(pad));
                assert_eq!(yq(&s), char_walk(&s), "pad={pad} sep={sep:?}");
            }
        }
    }

    /// #5675: [`write_json_body_jq`] copies the text between two escapes whole. It agrees with the
    /// `char`-at-a-time walk it replaced on every combination of the bytes that matter: each
    /// short escape, a `\u00xx` control, DEL, a C1 control (not escaped), and 1-, 2-, 3- and 4-byte
    /// characters on either side of a hit, and for a run of plain text long enough to cross every
    /// word and vector boundary a scan might use.
    #[test]
    fn jq_span_copying_agrees_with_a_char_walk_5675() {
        let char_walk = |s: &str| {
            let mut out = String::new();
            for c in s.chars() {
                match c {
                    '"' => out.push_str("\\\""),
                    '\\' => out.push_str("\\\\"),
                    '\x08' => out.push_str("\\b"),
                    '\x0c' => out.push_str("\\f"),
                    '\n' => out.push_str("\\n"),
                    '\r' => out.push_str("\\r"),
                    '\t' => out.push_str("\\t"),
                    c if (c as u32) < 0x20 || c == '\u{7f}' => {
                        out.push_str(&format!("\\u{:04x}", c as u32));
                    }
                    c => out.push(c),
                }
            }
            out
        };
        let pieces = [
            "",
            "a",
            "\"",
            "\\",
            "\u{8}",
            "\u{c}",
            "\n",
            "\r",
            "\t",
            "\u{0}",
            "\u{1f}",
            "\u{7f}",
            "\u{80}",
            "\u{9f}",
            "\u{e9}",
            "\u{2028}",
            "\u{1f600}",
        ];
        for a in pieces {
            for b in pieces {
                for c in pieces {
                    for d in pieces {
                        let s = format!("{a}{b}{c}{d}");
                        assert_eq!(jq(&s), char_walk(&s), "{s:?}");
                    }
                }
            }
        }
        for pad in 0..70usize {
            for hit in ["\"", "\\", "\n", "\u{7f}", "\u{1}"] {
                for wide in ["", "\u{e9}", "\u{1f600}"] {
                    let s = format!(
                        "{}{wide}{hit}{}{wide}{hit}",
                        "x".repeat(pad),
                        "y".repeat(pad)
                    );
                    assert_eq!(jq(&s), char_walk(&s), "pad={pad} hit={hit:?} wide={wide:?}");
                }
            }
        }
    }

    /// #5675: the byte predicate the span writer scans with and the `char` predicate the `-a` writer
    /// matches on name the same controls, over every byte and every code point below U+0100.
    #[test]
    fn jq_escape_predicates_agree_5675() {
        for b in 0..=u8::MAX {
            let control = is_jq_escaped_control(char::from(b));
            assert_eq!(control, b < 0x80 && is_jq_escaped_control_byte(b), "{b:#x}");
            assert_eq!(
                is_jq_escaped_byte(b),
                control || b == b'"' || b == b'\\',
                "{b:#x}"
            );
        }
    }

    #[test]
    fn escape_json_body_matches_the_writer_it_is_given() {
        for c in corpus() {
            let s = String::from(c);
            assert_eq!(escape_json_body(write_json_body_jq, &s), jq(&s), "jq/{c:?}");
            assert_eq!(escape_json_body(write_json_body_yq, &s), yq(&s), "yq/{c:?}");
        }
    }

    /// Run a whole string through [`AsciiEscapeWriter`].
    fn sink(s: &str) -> String {
        let mut out = String::new();
        AsciiEscapeWriter::new(&mut out).write_str(s).unwrap();
        out
    }

    /// The design invariant behind escaping at the sink (#1700): a body
    /// written with the *base* convention and then passed through the adapter
    /// is byte-for-byte what the dedicated ASCII writer produces. This is what
    /// lets `--ascii-output` reuse the M2 streamers untouched instead of
    /// threading a flag into all three of their string-writing routes.
    #[test]
    fn adapter_over_base_convention_equals_the_ascii_convention() {
        for c in corpus() {
            let s = String::from(c);
            assert_eq!(sink(&yq(&s)), yq_ascii(&s), "yq/{c:?}");
            assert_eq!(sink(&jq(&s)), jq_ascii(&s), "jq/{c:?}");
        }
    }

    /// Structure, punctuation and existing escapes pass through untouched:
    /// JSON's grammar admits no non-ASCII outside a string literal, which is
    /// what makes escaping at the sink equivalent to escaping in the writers.
    #[test]
    fn adapter_rewrites_only_non_ascii() {
        let structural = r#"{"a":[1,-2.5,true,false,null],"b":"x\ty"}"#;
        assert_eq!(sink(structural), structural);
        assert_eq!(sink("{\"k\":\"héllo\"}"), "{\"k\":\"h\\u00e9llo\"}");
        assert_eq!(sink("😀"), "\\ud83d\\ude00");
        assert_eq!(sink("\u{2028}"), "\\u2028");
    }

    /// Already-ASCII text survives a second pass unchanged, so a sink that
    /// also carries output from the DOM path (which escapes for itself) can
    /// never be double-escaped.
    #[test]
    fn adapter_is_idempotent() {
        for c in corpus() {
            let once = sink(&yq(&String::from(c)));
            assert_eq!(sink(&once), once, "{c:?}");
        }
    }

    /// The streamers write in many small pieces, one structural character at
    /// a time included. The adapter keeps no state between calls, so every
    /// chunking of the same text must produce the same bytes -- including the
    /// `write_char` fast path, which bypasses `write_str` entirely.
    #[test]
    fn adapter_is_chunking_independent() {
        let text = "{\"k\":\"héllo 😀 \u{2028}\",\"n\":1}";
        let whole = sink(text);
        assert_ne!(whole, text, "the sample must actually exercise escaping");

        let mut piecewise = String::new();
        {
            let mut w = AsciiEscapeWriter::new(&mut piecewise);
            for c in text.chars() {
                w.write_str(&String::from(c)).unwrap();
            }
        }
        assert_eq!(piecewise, whole);

        let mut by_char = String::new();
        {
            let mut w = AsciiEscapeWriter::new(&mut by_char);
            for c in text.chars() {
                w.write_char(c).unwrap();
            }
        }
        assert_eq!(by_char, whole);
    }
}
