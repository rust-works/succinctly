//! How go-yaml's encoder chooses a style for a string scalar.
//!
//! yq writes YAML through go-yaml, and a string it has just *decoded from JSON*
//! carries no source style of its own, so the encoder picks one: plain where it
//! can, otherwise single- or double-quoted. [`go_yaml_string_style`] reproduces
//! that choice for a single-line string, and [`write_go_yaml_double_quoted`] and
//! [`write_go_yaml_single_quoted`] write the quoted forms the way the emitter
//! does.
//!
//! This is the *encoding* rule, which is not the decoding rule in
//! [`super::scalar`]. go-yaml quotes a string that would *read back* as another
//! type, and its reader accepts YAML 1.1 leftovers (`0b11`, timestamps) that
//! the reader here ([`super::scalar::resolve_plain_yq`]) keeps as strings, so
//! the two answer differently for exactly those spellings.
//!
//! Every rule below was captured from yq v4.53.3 (`yq -p json -o yaml`), not
//! derived from go-yaml's source: `yes`, `no`, `on`, `off`, `y` and `n` stay
//! plain, and a base-60 spelling (`12:30:45`) does too.
//!
//! # What this does not cover
//!
//! [`go_yaml_string_style`] is [`None`] for a string with a line break (`\n`, `\r`,
//! U+0085, U+2028, U+2029): the single-line choice has nothing to say about it.
//! [`go_yaml_multiline_scalar`] writes those (#3587): a literal block, double quotes,
//! or single quotes across lines, and [`go_yaml_explicit_key_scalar`] the `? ` explicit-key
//! syntax for a key with a break or over 128 bytes.

use super::scalar::{resolve_plain_yq, ResolvedScalar};

#[cfg(not(test))]
use alloc::{
    borrow::Cow,
    format,
    string::{String, ToString},
};
#[cfg(test)]
use std::{
    borrow::Cow,
    format,
    string::{String, ToString},
};

/// The style go-yaml's encoder gives a single-line string scalar in block
/// context.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum EncodedStringStyle {
    /// Written bare: `name: a`.
    Plain,
    /// `'a: b'`, with `'` doubled. Chosen when plain would be read back as
    /// something else, or not at all (an indicator first, `: ` or ` #` inside,
    /// a leading or trailing space).
    SingleQuoted,
    /// `"1"`. Chosen when the string would read back as another type, and when
    /// it holds a character the emitter will not write raw.
    DoubleQuoted,
}

/// The style go-yaml's encoder gives `s`, in flow context (inside `[...]` or
/// `{...}`) when `flow` is set and in block context otherwise, or `None` for a
/// string with a line break (see the module docs).
///
/// Flow context quotes more: a `,`, `[`, `]`, `{`, `}` or `?` anywhere, and a `:`
/// anywhere (not only before a blank), because each can end or restructure a flow
/// collection (`{v: ['a:b', 'x,y']}`), where block context leaves them bare.
#[must_use]
pub(crate) fn go_yaml_string_style(s: &str, flow: bool) -> Option<EncodedStringStyle> {
    go_yaml_string_style_typed(s, flow, true)
}

/// Whether go-yaml's emitter single-quotes `s` where it sits in flow context as a *plain*
/// scalar read from the source, whatever type it resolves to.
///
/// The emitter decides on the characters alone (`flow_indicators`), so a plain `x:y`,
/// `http://a`, `12:30:45`, `2001-12-14T21:59:43Z` or `a?b` inside `[...]` or `{...}` is
/// written `'x:y'` and the type check [`go_yaml_string_style`] adds does not apply: a plain
/// scalar of another type is still quoted when it holds a `:` or `?` (#5467).
#[must_use]
pub(crate) fn flow_plain_needs_single_quotes(s: &str) -> bool {
    matches!(
        go_yaml_string_style_typed(s, true, false),
        Some(EncodedStringStyle::SingleQuoted)
    )
}

/// [`go_yaml_string_style`], optionally without the type check: with an explicit `!!str`
/// tag in front (yq's `style = "tagged"`, #4066) a string that would read back as
/// another type is written plain, since the tag already says what it is (`!!str 1`).
fn go_yaml_string_style_typed(s: &str, flow: bool, typed: bool) -> Option<EncodedStringStyle> {
    if has_break(s) {
        return None;
    }
    // yaml.v3 `stringv`: a string that would resolve to another tag when
    // written plain is double-quoted. The empty string resolves to null.
    if typed && resolves_to_non_str(s) {
        return Some(EncodedStringStyle::DoubleQuoted);
    }
    // The emitter's `yaml_emitter_analyze_scalar`, for block context and a
    // string with no line break.
    let mut special = false;
    let document_marker = s.starts_with("---") || s.starts_with("...");
    let mut block_indicators = document_marker;
    let mut flow_indicators = document_marker;
    let mut preceded_by_blank = true;
    let mut chars = s.chars().peekable();
    let mut first = true;
    while let Some(c) = chars.next() {
        // `is_blankz` of the next character: a blank, or the end of the string.
        let followed_by_blank = chars.peek().is_none_or(|&n| is_blankz(n));
        if first {
            match c {
                '#' | ',' | '[' | ']' | '{' | '}' | '&' | '*' | '!' | '|' | '>' | '\'' | '"'
                | '%' | '@' | '`' => {
                    block_indicators = true;
                    flow_indicators = true;
                }
                '?' | ':' => {
                    flow_indicators = true;
                    block_indicators |= followed_by_blank;
                }
                '-' if followed_by_blank => {
                    block_indicators = true;
                    flow_indicators = true;
                }
                _ => {}
            }
        } else {
            match c {
                ',' | '?' | '[' | ']' | '{' | '}' => flow_indicators = true,
                ':' => {
                    flow_indicators = true;
                    block_indicators |= followed_by_blank;
                }
                '#' if preceded_by_blank => {
                    block_indicators = true;
                    flow_indicators = true;
                }
                _ => {}
            }
        }
        special |= !is_printable(c);
        preceded_by_blank = is_blankz(c);
        first = false;
    }
    if special {
        Some(EncodedStringStyle::DoubleQuoted)
    } else if (if flow {
        flow_indicators
    } else {
        block_indicators
    }) || s.starts_with(' ')
        || s.ends_with(' ')
    {
        Some(EncodedStringStyle::SingleQuoted)
    } else {
        Some(EncodedStringStyle::Plain)
    }
}

/// A character go-yaml's emitter treats as a line break, other than `\r`, which it
/// will not write raw.
fn is_yaml_line_break(c: char) -> bool {
    matches!(c, '\n' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// Whether go-yaml writes a string with a line break double-quoted.
///
/// Whatever the requested style: a character its emitter will not write raw (a control,
/// `\r`, a character outside the BMP) or a space before a line break (libyaml's
/// `special_characters` and `space_break`).
pub fn go_yaml_forces_double_quotes(s: &str) -> bool {
    let printable = |c: char| {
        matches!(
            c,
            '\n' | '\t' | '\u{20}'..='\u{7E}' | '\u{A0}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}'
        ) && c != '\u{FEFF}'
    };
    let mut previous = '\0';
    for c in s.chars() {
        if !printable(c) || (previous == ' ' && is_yaml_line_break(c)) {
            return true;
        }
        previous = c;
    }
    false
}

/// The block scalar (`|` literal or `>` folded) go-yaml writes for `s`.
///
/// Header line included and without the final line break (the entry separator
/// supplies it), or `None` when go-yaml would not write one (#2707, #3587).
///
/// `indent` is the indent of the content lines and `digit` the indentation indicator written
/// when the first line starts with a space or a tab (`|2-`): the column of the content less
/// that of the node it hangs from, which is one indent step under a mapping key and two under a
/// `- ` (#8750). Ported from libyaml's
/// `yaml_emitter_analyze_scalar` (what disqualifies a block) and
/// `yaml_emitter_write_{literal,folded}_scalar` (how it is written), then
/// checked against yq v4.53.3 on random strings:
///
/// - the chomping indicator comes from the trailing breaks: none is `-`, one
///   is clip (no indicator), two or more (or a lone break) is `+`;
/// - a string go-yaml cannot write as a block (empty, a character it will not
///   write raw, a space before a break, a trailing space, any break other
///   than `\n`) is `None`, and its caller falls back to quoting;
/// - folded writes an empty line for a `\n` between two lines that folding would join:
///   neither empty nor more-indented.
///
/// go-yaml differs in three places, and its output then reads back as another string or not
/// at all, which is why none is followed (ADR-0018, #836, #3587, #8745, #8749): it writes the
/// indentation indicator only for a string whose very first character is a space, it
/// decides the folded writer's empty lines without looking at the line after the break
/// (so one lands before a more-indented line, and none anywhere in a string that starts
/// with a space or a tab), and after the last line of a kept (`>+`) run it writes one that
/// the value then gains.
pub fn go_yaml_block_scalar(s: &str, folded: bool, indent: &str, digit: usize) -> Option<String> {
    if s.is_empty() || digit == 0 || digit > 9 {
        return None;
    }
    let last = s.chars().next_back()?;
    if go_yaml_forces_double_quotes(s) || last == ' ' || (last != '\n' && is_yaml_line_break(last))
    {
        return None;
    }
    // Past the leading breaks, as `stream_yaml_block_scalar` does for a source block
    // scalar (#836): without the indicator `"\n a"` reads back as `"\na"`, and yq cannot
    // read a block whose first line starts with a tab (#8745).
    let first_is_blank = matches!(
        s.chars().find(|&c| !is_yaml_line_break(c)),
        Some(' ' | '\t')
    );
    let hint = if first_is_blank {
        char::from_digit(digit as u32, 10)?.to_string()
    } else {
        String::new()
    };
    let breaks_at_end = s
        .chars()
        .rev()
        .take_while(|&c| is_yaml_line_break(c))
        .count();
    let chomp = match breaks_at_end {
        0 => "-",
        1 if s.len() > 1 => "",
        _ => "+",
    };
    crate::text::stream_region::note_block_scalar(chomp == "+");
    let mut out = format!("{}{hint}{chomp}\n", if folded { '>' } else { '|' });
    // The final break is the entry separator, not content.
    let text: &str = s.strip_suffix(is_yaml_line_break).unwrap_or(s);
    if folded {
        // A line that starts with a blank is more-indented, and folding keeps the breaks
        // around it as they are.
        let folds = |c: char| !matches!(c, ' ' | '\t');
        let starts_folding = s
            .chars()
            .find(|&c| !is_yaml_line_break(c))
            .is_some_and(folds);
        let mut breaks = true;
        let mut leading_spaces = true;
        for (at, c) in text.char_indices() {
            if is_yaml_line_break(c) {
                // Asked once per run of breaks, at its first one.
                if !breaks
                    && !leading_spaces
                    && c == '\n'
                    && text[at..]
                        .trim_start_matches(is_yaml_line_break)
                        .chars()
                        .next()
                        // None follows in a kept run, where a line would be content (#8749).
                        .is_some_and(folds)
                {
                    out.push('\n');
                }
                out.push(c);
                breaks = true;
            } else {
                if breaks {
                    out.push_str(indent);
                    leading_spaces = matches!(c, ' ' | '\t');
                }
                out.push(c);
                breaks = false;
            }
        }
        // The final break, when the string ended in one, still goes through the
        // loop above in go-yaml and earns its extra empty line. The block is clipped
        // then, so the line changes nothing.
        if s.ends_with('\n') && !breaks && !leading_spaces && starts_folding {
            out.push('\n');
        }
    } else {
        let mut breaks = true;
        for c in text.chars() {
            if is_yaml_line_break(c) {
                out.push(c);
                breaks = true;
            } else {
                if breaks {
                    out.push_str(indent);
                }
                out.push(c);
                breaks = false;
            }
        }
    }
    Some(out)
}

/// Whether `rendered`, a value as a writer printed it after any leading space, anchor and tag,
/// opens a block scalar: its first line is then the header, where a same-line comment goes, and
/// anything appended after its last line is content.
#[doc(hidden)]
pub fn opens_block_scalar(rendered: &str) -> bool {
    let mut rest = rendered.trim_start_matches(' ');
    while rest.starts_with(['&', '!']) {
        match rest.split_once(' ') {
            Some((_, after)) => rest = after,
            None => break,
        }
    }
    rest.starts_with(['|', '>'])
}

/// A string holding a line break, as go-yaml's encoder writes it in block context (#3587).
///
/// `None` for a string with none. `indent` is the indent of a literal block's
/// lines (and of what follows a break inside single quotes) and `step` the width of one
/// indent unit, as for [`go_yaml_block_scalar`]; the text has no final line break.
///
/// - A `\n` asks for the literal style, which the emitter allows or turns into double
///   quotes ([`go_yaml_block_scalar`]).
/// - Any other break (`\r`, U+0085, U+2028, U+2029) asks for plain, which a break
///   refuses; single quotes take it unless the string holds a character the emitter
///   will not write raw (`\r`, U+0085, a tab) or a space next to a break, and double
///   quotes otherwise. Inside single quotes a break is written as itself and the
///   next character is indented.
#[must_use]
pub fn go_yaml_multiline_scalar(s: &str, indent: &str, step: usize) -> Option<String> {
    if !has_break(s) {
        return None;
    }
    if s.contains('\n') {
        return Some(
            go_yaml_block_scalar(s, false, indent, step)
                .unwrap_or_else(|| go_yaml_double_quoted_scalar(s)),
        );
    }
    let mut previous = '\0';
    let refused = s.chars().any(|c| {
        let adjacent = (previous == ' ' && is_break(c)) || (is_break(previous) && c == ' ');
        previous = c;
        !is_printable(c) || adjacent
    });
    if refused {
        return Some(go_yaml_double_quoted_scalar(s));
    }
    let mut out = String::with_capacity(s.len() + 2);
    out.push('\'');
    let mut breaks = false;
    for c in s.chars() {
        if is_break(c) {
            out.push(c);
            breaks = true;
        } else {
            if breaks {
                out.push_str(indent);
            }
            if c == '\'' {
                out.push('\'');
            }
            out.push(c);
            breaks = false;
        }
    }
    out.push('\'');
    Some(out)
}

/// Whether `s` is written as an ordinary `key:` (#3587).
///
/// One line and at most 128 bytes (`yaml_emitter_check_simple_key`). Cheap, for a caller
/// that would otherwise build the indent [`go_yaml_explicit_key_scalar`] takes for every key.
#[must_use]
pub fn go_yaml_key_is_simple(s: &str) -> bool {
    s.len() <= 128 && !has_break(s)
}

/// The scalar go-yaml writes after the `? ` of a mapping key that needs explicit-key
/// syntax, or `None` for a key that is written the ordinary way (#3587).
///
/// `yaml_emitter_check_simple_key`: a key is simple only if its scalar is one line and
/// at most 128 bytes. The scalar after the `? ` is chosen as a value's is (the
/// restriction to a simple key does not apply to it): [`go_yaml_multiline_scalar`] for a
/// line break, the single-line choice for a long key.
#[must_use]
pub fn go_yaml_explicit_key_scalar(s: &str, indent: &str, step: usize) -> Option<String> {
    if go_yaml_key_is_simple(s) {
        return None;
    }
    go_yaml_multiline_scalar(s, indent, step).or_else(|| go_yaml_string_scalar(s, false))
}

/// Writes `s` in the style go-yaml's encoder picks, or returns `None` for a line break.
///
/// The one place a [`EncodedStringStyle`] becomes text, so the streaming route, the
/// computed-value streamer and [`go_yaml_string_scalar`] cannot drift apart. `None` is
/// [`go_yaml_string_style`]'s own (see the module docs) and writes nothing.
pub(crate) fn write_go_yaml_string<Out: core::fmt::Write>(
    out: &mut Out,
    s: &str,
    flow: bool,
) -> Option<core::fmt::Result> {
    Some(match go_yaml_string_style(s, flow)? {
        EncodedStringStyle::Plain => out.write_str(s),
        EncodedStringStyle::SingleQuoted => write_go_yaml_single_quoted(out, s),
        EncodedStringStyle::DoubleQuoted => write_go_yaml_double_quoted(out, s),
    })
}

/// `s` as the YAML scalar go-yaml's encoder writes, or `None` for a line break.
#[must_use]
pub(crate) fn go_yaml_string_scalar(s: &str, flow: bool) -> Option<String> {
    let mut out = String::new();
    write_go_yaml_string(&mut out, s, flow)?.ok()?;
    Some(out)
}

/// `s` single-quoted, when it sits in flow context and holds a flow indicator that go-yaml's
/// emitter quotes a plain scalar for whatever type it resolves to (#5469, #5467), as a key or as a
/// value: `Some("'12:30:45'")`. `None` otherwise, for the caller to write as it was.
fn flow_single_quoted(s: &str, flow: bool) -> Option<String> {
    if !flow || s.is_empty() || !flow_plain_needs_single_quotes(s) {
        return None;
    }
    let mut out = String::new();
    // Writing into a `String` cannot fail.
    write_go_yaml_single_quoted(&mut out, s).ok()?;
    Some(out)
}

/// The scalar the yq command line's DOM writer should print for a string that has no
/// style of its own to preserve, or `None` to leave it to that writer's older rule.
///
/// A string with no recorded style is either decoded from JSON, computed by a filter,
/// or a *plain* scalar of a YAML document, and the DOM holds only its text, so which
/// it was is the `json_sourced` flag and a guess:
///
/// - **JSON** (`json_sourced`): always a real string, so it takes go-yaml's choice
///   (`"1"`, `'- x'`, `a b`).
/// - **A YAML document**: a spelling yq reads as another type is most likely a plain
///   scalar of that type, which must be echoed or its type would change on any write.
///   A *key* (`200: ok`, `~: v`, `2001-12-14T01:02:03Z: a`) is echoed as it is, except
///   the empty one, which is left to the caller, and, inside `[...]` or `{...}`, one with a
///   flow indicator (`12:30:45`, `2001-12-14T01:02:03Z`), which is single-quoted as a value is
///   (#5469). A *value* is left to the caller when
///   yq's reader here calls it a string and yq does not (a timestamp, `0b11`); `<<` is quoted (#5833); one the core schema also types (`true`, `1`, `null`) can only be a
///   string that was quoted or computed, and is quoted.
///
/// `flow` is whether the scalar sits inside `[...]` or `{...}`. A string with a line
/// break is `None`.
#[must_use]
pub fn go_yaml_dom_scalar(s: &str, flow: bool, json_sourced: bool, is_key: bool) -> Option<String> {
    if !json_sourced && resolves_to_non_str(s) {
        if is_key {
            if s.is_empty() {
                return None;
            }
            return Some(flow_single_quoted(s, flow).unwrap_or_else(|| String::from(s)));
        }
        // A plain `<<` from the document carries its `!!merge` tag and is written behind it
        // (#5833), so an untagged one is a string that was quoted or computed, and is quoted, as
        // yq writes `.z = "<<"` (`z: "<<"`).
        if s == "<<" {
            return Some(String::from("\"<<\""));
        }
        if matches!(resolve_plain_yq(s), ResolvedScalar::Str) {
            // Inside `[...]` or `{...}` yq quotes by characters alone, so a plain timestamp or
            // `12:30:45` is single-quoted there even though it is left bare in block context
            // (#5469).
            return flow_single_quoted(s, flow);
        }
    }
    go_yaml_string_scalar(s, flow)
}

/// The scalar go-yaml writes after an explicit `!!str` tag, or `None` for a line break.
///
/// For yq's `style = "tagged"` (#4066): the usual choice of style without the rule that
/// quotes a string reading back as another type. Empty for the empty string, which is
/// the tag alone (`a: !!str`).
#[must_use]
pub fn go_yaml_tagged_str_scalar(s: &str, flow: bool) -> Option<String> {
    let mut out = String::new();
    match go_yaml_string_style_typed(s, flow, false)? {
        EncodedStringStyle::Plain => out.push_str(s),
        EncodedStringStyle::SingleQuoted => write_go_yaml_single_quoted(&mut out, s).ok()?,
        EncodedStringStyle::DoubleQuoted => write_go_yaml_double_quoted(&mut out, s).ok()?,
    }
    Some(out)
}

/// `s` as go-yaml's emitter writes a double-quoted scalar, as a string.
///
/// For the yq command line's DOM writer (#2707): the fallback for a string it was
/// asked to write as a block scalar (`style = "literal"`) that go-yaml cannot.
#[must_use]
pub fn go_yaml_double_quoted_scalar(s: &str) -> String {
    let mut out = String::new();
    // Writing into a `String` cannot fail.
    let _ = write_go_yaml_double_quoted(&mut out, s);
    out
}

/// `s` as go-yaml's emitter writes a double-quoted scalar, quotes included.
///
/// Escapes `"` and `\`, and every character the emitter will not write raw
/// (anything outside its printable set), with go-yaml's own escape letters and
/// upper-case hex: `\t`, `\x01`, `\x7F`, `\N` for U+0085, `\uFEFF`, and
/// `\U0001F600` for a character outside the BMP.
///
/// One quirk, captured from yq: a string that *starts* with U+FEFF has every
/// character after it escaped too, ASCII included (`\uFEFF\x78` for `\u{FEFF}x`,
/// a space as `\x20`, U+00A0 as `\_`). A BOM anywhere else changes nothing for
/// the characters around it.
pub(crate) fn write_go_yaml_double_quoted<Out: core::fmt::Write>(
    out: &mut Out,
    s: &str,
) -> core::fmt::Result {
    // The common case, printable ASCII with nothing to escape, is written whole.
    if s.bytes()
        .all(|b| (0x20..0x7F).contains(&b) && b != b'"' && b != b'\\')
    {
        out.write_char('"')?;
        out.write_str(s)?;
        return out.write_char('"');
    }
    out.write_char('"')?;
    let escape_all = s.starts_with('\u{FEFF}');
    for c in s.chars() {
        match c {
            '"' => out.write_str("\\\"")?,
            '\\' => out.write_str("\\\\")?,
            c if !escape_all && is_printable(c) && !is_break(c) => out.write_char(c)?,
            '\0' => out.write_str("\\0")?,
            '\u{07}' => out.write_str("\\a")?,
            '\u{08}' => out.write_str("\\b")?,
            '\t' => out.write_str("\\t")?,
            '\n' => out.write_str("\\n")?,
            '\u{0B}' => out.write_str("\\v")?,
            '\u{0C}' => out.write_str("\\f")?,
            '\r' => out.write_str("\\r")?,
            '\u{1B}' => out.write_str("\\e")?,
            '\u{85}' => out.write_str("\\N")?,
            '\u{A0}' => out.write_str("\\_")?,
            '\u{2028}' => out.write_str("\\L")?,
            '\u{2029}' => out.write_str("\\P")?,
            c => {
                let v = c as u32;
                if v <= 0xFF {
                    write!(out, "\\x{v:02X}")?;
                } else if v <= 0xFFFF {
                    write!(out, "\\u{v:04X}")?;
                } else {
                    write!(out, "\\U{v:08X}")?;
                }
            }
        }
    }
    out.write_char('"')
}

/// Whether `s` holds U+2028 or U+2029 (#4865).
///
/// Of go-yaml's line breaks these are the two its scanner keeps as characters in a folded scalar,
/// and its emitter writes them followed by the indent, inside single quotes.
fn has_unicode_line_separator(s: &str) -> bool {
    !s.is_ascii() && s.chars().any(|c| matches!(c, '\u{2028}' | '\u{2029}'))
}

/// A string whose only line breaks are U+2028/U+2029, as yq writes a YAML source scalar (#4865).
///
/// `None` for any other string, which keeps the source's own spelling. The one definition the
/// streaming route, the write route and a flow item share; [`go_yaml_multiline_scalar`] has the
/// layout rules, and `indent` is the indent of the scalar itself.
#[must_use]
pub fn go_yaml_unicode_separator_scalar(s: &str, indent: &str, step: usize) -> Option<String> {
    if s.contains('\n') || !has_unicode_line_separator(s) {
        return None;
    }
    go_yaml_multiline_scalar(s, indent, step)
}

/// A source single-quoted scalar whose value holds a line feed, as yq writes it back (#6058).
///
/// `None` for a string with no `\n` (a plain one-line value, or one whose only breaks are
/// U+2028/U+2029, which [`go_yaml_unicode_separator_scalar`] spells). A single-quoted scalar
/// holds a `\n` only where its source had an empty line, and go-yaml keeps the style it was
/// read in (`yaml_emitter_write_single_quoted`): a `\n` that follows a non-break character is
/// written twice (a single break would fold back to a space), later breaks of the same run once,
/// and the next character after a break is indented by `indent`, the indent of the scalar's
/// continuation lines. `a: 'x<LF><LF>  y'` is `x\ny`; the break at the very end is written
/// the same way and leaves the closing quote at the start of its line.
///
/// A character the emitter will not write raw, or a space next to a break (the analysis that
/// stops single quotes), gives double quotes, as in [`go_yaml_multiline_scalar`].
#[must_use]
pub fn go_yaml_single_quoted_line_feed(s: &str, indent: &str) -> Option<String> {
    if !s.contains('\n') {
        return None;
    }
    let mut previous = '\0';
    let refused = s.chars().any(|c| {
        let adjacent = (previous == ' ' && is_break(c)) || (is_break(previous) && c == ' ');
        previous = c;
        !is_printable(c) || adjacent
    });
    if refused {
        return Some(go_yaml_double_quoted_scalar(s));
    }
    let mut out = String::with_capacity(s.len() + 4);
    out.push('\'');
    let mut breaks = false;
    for c in s.chars() {
        if is_break(c) {
            if !breaks && c == '\n' {
                out.push('\n');
            }
            out.push(c);
            breaks = true;
        } else {
            if breaks {
                out.push_str(indent);
            }
            if c == '\'' {
                out.push('\'');
            }
            out.push(c);
            breaks = false;
        }
    }
    out.push('\'');
    Some(out)
}

/// Whether `s` holds a character go-yaml's emitter will not write raw.
///
/// A tab, DEL, a C1 control, U+FEFF or a character outside the BMP keeps a string out of the plain
/// and single-quoted styles whatever style its source had (#4858). A line break (`\n`, U+0085,
/// U+2028, U+2029) is left to the line-break rules, which differ from this one.
#[must_use]
pub fn has_unwritable_char(s: &str) -> bool {
    unwritable_char(s, false)
}

/// [`has_unwritable_char`] for the content of a block scalar, where a tab is written as it is
/// (`|-` over `x<TAB>y` stays a literal block in yq).
#[must_use]
pub(crate) fn has_unwritable_char_in_block(s: &str) -> bool {
    unwritable_char(s, true)
}

fn unwritable_char(s: &str, tab_ok: bool) -> bool {
    !s.bytes().all(|b| (0x20..0x7F).contains(&b) || b == b'\n')
        && s.chars()
            .any(|c| !(is_break(c) || is_printable(c) || (tab_ok && c == '\t')))
}

/// `s` as go-yaml's emitter writes a single-quoted scalar, quotes included: `'`
/// is doubled and everything else is raw. A string with a character the emitter will not write
/// raw ([`has_unwritable_char`]) is double-quoted instead, as yq re-emits a single-quoted source
/// scalar that holds one (#4858).
pub(crate) fn write_go_yaml_single_quoted<Out: core::fmt::Write>(
    out: &mut Out,
    s: &str,
) -> core::fmt::Result {
    if has_unwritable_char(s) {
        return write_go_yaml_double_quoted(out, s);
    }
    out.write_char('\'')?;
    for c in s.chars() {
        if c == '\'' {
            out.write_char('\'')?;
        }
        out.write_char(c)?;
    }
    out.write_char('\'')
}

/// Whether `s` holds a line break. The ASCII breaks are a byte scan, and the
/// three that are not ASCII (U+0085, U+2028, U+2029) are only looked for in a
/// string that has a non-ASCII character at all, so the common string costs one
/// pass of byte compares.
fn has_break(s: &str) -> bool {
    s.bytes().any(|b| matches!(b, b'\n' | b'\r')) || (!s.is_ascii() && s.chars().any(is_break))
}

/// go-yaml's `is_break`: the characters it treats as a line break.
fn is_break(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
}

/// go-yaml's `is_blankz` for a character: a space, a tab or a line break. (The
/// `z` is the end of the string, which the one caller that can see it, in
/// [`go_yaml_string_style`], counts as blank itself.)
fn is_blankz(c: char) -> bool {
    matches!(c, ' ' | '\t') || is_break(c)
}

/// go-yaml's `is_printable`: the characters the emitter writes raw. Excludes
/// controls (tab included), DEL, the C1 block, U+FEFF, U+FFFE/U+FFFF and every
/// character outside the BMP.
fn is_printable(c: char) -> bool {
    matches!(
        c,
        '\n' | '\u{20}'..='\u{7E}' | '\u{A0}'..='\u{D7FF}' | '\u{E000}'..='\u{FFFD}'
    ) && c != '\u{FEFF}'
}

/// Whether yaml.v3's `resolve("", s)` gives `s` a tag other than `!!str`, which
/// is when the encoder quotes it.
fn resolves_to_non_str(s: &str) -> bool {
    go_yaml_resolved_tag(s) != "!!str"
}

/// The tag yaml.v3's `resolve("", s)` gives a plain scalar spelled `s` (#2796).
///
/// What go-yaml's encoder compares an assigned tag against: a tag equal to this one is
/// implicit and not written. `-0` is a float (captured from yq: `tag = "!!float"` leaves
/// `-0` bare and `tag = "!!int"` writes `!!int -0`).
#[must_use]
pub fn go_yaml_resolved_tag(s: &str) -> &'static str {
    // `resolveMap`: the keywords, including the empty string (null) and `<<`.
    match s {
        "" | "~" | "null" | "Null" | "NULL" => return "!!null",
        "true" | "True" | "TRUE" | "false" | "False" | "FALSE" => return "!!bool",
        ".nan" | ".NaN" | ".NAN" | ".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF"
        | "-.inf" | "-.Inf" | "-.INF" => return "!!float",
        "<<" => return "!!merge",
        _ => {}
    }
    match s.as_bytes()[0] {
        b'.' if is_go_float(s) => "!!float",
        b'0'..=b'9' | b'+' | b'-' => {
            if is_timestamp(s) {
                return "!!timestamp";
            }
            // yaml.v3 strips every underscore before it tries an integer or a
            // float, so `1_000` and `0x1_f` are numbers.
            let plain = without_underscores(s);
            if s == "-0" {
                "!!float"
            } else if is_go_int(&plain) {
                "!!int"
            } else if matches_yaml_float(&plain) && is_finite_float(&plain) {
                "!!float"
            } else {
                "!!str"
            }
        }
        _ => "!!str",
    }
}

/// `s` without its underscores, borrowed when it has none (the common case, a
/// number, a date or a version, so a string that starts like one allocates
/// nothing).
fn without_underscores(s: &str) -> Cow<'_, str> {
    if s.contains('_') {
        Cow::Owned(s.chars().filter(|&c| c != '_').collect::<String>())
    } else {
        Cow::Borrowed(s)
    }
}

/// Go's `strconv.ParseInt(s, 0, 64)` or `ParseUint(s, 0, 64)` succeeds: an
/// optional sign, then a `0b`/`0o`/`0x` prefix or a leading `0` for octal, and
/// a value that fits (a sign is not accepted by `ParseUint`, so only an
/// unsigned value may use the full `u64` range).
fn is_go_int(s: &str) -> bool {
    let (negative, signed, rest) = match s.as_bytes().first() {
        Some(b'-') => (true, true, &s[1..]),
        Some(b'+') => (false, true, &s[1..]),
        _ => (false, false, s),
    };
    let bytes = rest.as_bytes();
    let (radix, digits) = match bytes {
        [] => return false,
        [b'0', p, ..] if bytes.len() >= 3 && matches!(*p | 0x20, b'b' | b'o' | b'x') => {
            match *p | 0x20 {
                b'b' => (2, &rest[2..]),
                b'o' => (8, &rest[2..]),
                _ => (16, &rest[2..]),
            }
        }
        [b'0', ..] => (8, &rest[1..]),
        _ => (10, rest),
    };
    // `0` alone is octal with no digits left, which Go accepts as zero.
    if digits.is_empty() {
        return radix == 8 && rest == "0";
    }
    let mut value: u128 = 0;
    for d in digits.bytes() {
        let Some(digit) = (d as char).to_digit(radix) else {
            return false;
        };
        value = value * u128::from(radix) + u128::from(digit);
        if value > u128::from(u64::MAX) {
            return false;
        }
    }
    let limit = match (signed, negative) {
        (false, _) => u128::from(u64::MAX),
        (true, true) => 1u128 << 63,
        (true, false) => (1u128 << 63) - 1,
    };
    value <= limit
}

/// yaml.v3's `yamlStyleFloat`:
/// `^[-+]?(\.[0-9]+|[0-9]+(\.[0-9]*)?)([eE][-+]?[0-9]+)?$`.
fn matches_yaml_float(s: &str) -> bool {
    let b = s.as_bytes();
    let mut i = usize::from(matches!(b.first(), Some(b'-' | b'+')));
    let digits = |i: &mut usize| {
        let start = *i;
        while b.get(*i).is_some_and(u8::is_ascii_digit) {
            *i += 1;
        }
        *i - start
    };
    if b.get(i) == Some(&b'.') {
        i += 1;
        if digits(&mut i) == 0 {
            return false;
        }
    } else {
        if digits(&mut i) == 0 {
            return false;
        }
        if b.get(i) == Some(&b'.') {
            i += 1;
            digits(&mut i);
        }
    }
    if matches!(b.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(b.get(i), Some(b'-' | b'+')) {
            i += 1;
        }
        if digits(&mut i) == 0 {
            return false;
        }
    }
    i == b.len()
}

/// Go's `ParseFloat` accepts `s` without a range error: a float that overflows
/// to infinity (`1e999`) is an error there, so it stays a string.
fn is_finite_float(s: &str) -> bool {
    s.parse::<f64>().is_ok_and(f64::is_finite)
}

/// yaml.v3's `strconv.ParseFloat(in, 64)` for a string that starts with `.`:
/// `.` digits, an optional exponent, with single underscores allowed between
/// digits as in a Go literal.
fn is_go_float(s: &str) -> bool {
    let b = s.as_bytes();
    // `_` only between two digits.
    let underscores_ok = b.iter().enumerate().all(|(i, &c)| {
        c != b'_'
            || (i > 0 && i + 1 < b.len() && b[i - 1].is_ascii_digit() && b[i + 1].is_ascii_digit())
    });
    if !underscores_ok {
        return false;
    }
    let plain = without_underscores(s);
    matches_yaml_float(&plain) && is_finite_float(&plain)
}

/// yaml.v3's `parseTimestamp`: four digits and a `-`, then Go's `time.Parse`
/// against `2006-1-2T15:4:5.999999999Z07:00` (also with a lower-case `t`),
/// `2006-1-2 15:4:5.999999999` and `2006-1-2`.
fn is_timestamp(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() < 5 || !b[..4].iter().all(u8::is_ascii_digit) || b[4] != b'-' {
        return false;
    }
    let year: u32 = s[..4].parse().unwrap_or(0);
    let mut cur = Cursor { b, i: 5 };
    let Some(month) = cur.number(1, 12) else {
        return false;
    };
    if !cur.eat(b'-') {
        return false;
    }
    let Some(_day) = cur.number(1, days_in_month(year, month)) else {
        return false;
    };
    if cur.done() {
        return true;
    }
    let zone = match cur.next() {
        Some(b'T' | b't') => true,
        Some(b' ') => false,
        _ => return false,
    };
    if cur.number(0, 23).is_none()
        || !cur.eat(b':')
        || cur.number(0, 59).is_none()
        || !cur.eat(b':')
        || cur.number(0, 59).is_none()
    {
        return false;
    }
    // Any number of fractional digits, after `.` or `,`.
    if matches!(cur.peek(), Some(b'.' | b','))
        && cur.b.get(cur.i + 1).is_some_and(u8::is_ascii_digit)
    {
        cur.i += 1;
        while cur.peek().is_some_and(|c| c.is_ascii_digit()) {
            cur.i += 1;
        }
    }
    if !zone {
        return cur.done();
    }
    // `Z07:00`: `Z`, or a sign and `hh:mm` (a range check that, as in Go, allows
    // 24 hours and 60 minutes).
    if cur.eat(b'Z') {
        return cur.done();
    }
    if !matches!(cur.next(), Some(b'+' | b'-')) {
        return false;
    }
    let (Some(h), Some(m)) = (cur.fixed2(), {
        if cur.eat(b':') {
            cur.fixed2()
        } else {
            None
        }
    }) else {
        return false;
    };
    h <= 24 && m <= 60 && cur.done()
}

/// The number of days in `month` (1-12) of `year`, as Go's `daysIn`.
fn days_in_month(year: u32, month: u32) -> u32 {
    match month {
        4 | 6 | 9 | 11 => 30,
        2 if year.is_multiple_of(4) && (!year.is_multiple_of(100) || year.is_multiple_of(400)) => {
            29
        }
        2 => 28,
        _ => 31,
    }
}

/// A byte cursor for [`is_timestamp`].
struct Cursor<'a> {
    b: &'a [u8],
    i: usize,
}

impl Cursor<'_> {
    fn peek(&self) -> Option<u8> {
        self.b.get(self.i).copied()
    }

    fn next(&mut self) -> Option<u8> {
        let c = self.peek()?;
        self.i += 1;
        Some(c)
    }

    fn eat(&mut self, c: u8) -> bool {
        let hit = self.peek() == Some(c);
        self.i += usize::from(hit);
        hit
    }

    fn done(&self) -> bool {
        self.i == self.b.len()
    }

    /// Go's `getnum(value, false)`: one or two digits, in `lo..=hi`.
    fn number(&mut self, lo: u32, hi: u32) -> Option<u32> {
        let first = self.peek().filter(u8::is_ascii_digit)?;
        self.i += 1;
        let mut n = u32::from(first - b'0');
        if let Some(second) = self.peek().filter(u8::is_ascii_digit) {
            self.i += 1;
            n = n * 10 + u32::from(second - b'0');
        }
        (lo..=hi).contains(&n).then_some(n)
    }

    /// Go's `getnum(value, true)`: exactly two digits.
    fn fixed2(&mut self) -> Option<u32> {
        let a = self.peek().filter(u8::is_ascii_digit)?;
        let c = self.b.get(self.i + 1).copied().filter(u8::is_ascii_digit)?;
        self.i += 2;
        Some(u32::from(a - b'0') * 10 + u32::from(c - b'0'))
    }
}

#[cfg(test)]
mod tests;
