//! yq's `--header-preprocess` glues the line after a leading `--- <text>` marker line onto the
//! text of the marker line (#6276).
//!
//! yq's YAML decoder (`processReadStream`, `pkg/yqlib/decoder_yaml.go`, v4.53.3) reads the head
//! of its input line by line before go-yaml sees it. It sets aside every line that is blank, a
//! `#` comment, a `%YAML` directive or a bare `---` marker, up to the first line that is none of
//! those. A marker with text after it on the same line (`--- x`) is split: the marker and the
//! blanks after it go to the set-aside header and the remainder is pushed back onto the reader,
//! **without the line's own line break**. The remainder therefore continues straight into the
//! next line:
//!
//! ```text
//! --- x          is read as   x y        (the break between x and y is gone, so "xy")
//! y
//! ```
//!
//! The pushed-back text is read as a line again, so it can be a comment (`--- # c⏎x` reads the
//! comment `# cx`, and the document is the line after it), another marker (`--- --- x`, which
//! eats a second break) or the start of an ordinary line (`--- x⏎--- y` is the scalar
//! `x--- y`, and `--- a: 1⏎b: 2` is the refused `a: 1b: 2`).
//!
//! `succinctly yq` indexes the text it is given, so this port keeps the first marker and cuts
//! out what yq's stream no longer holds: the break yq loses (`--- x⏎y` is indexed as `--- xy⏎`;
//! a `\n`, or a `\r\n` as a pair), the blanks in front of the marker (`␠␠--- x⏎y` is `xy` in
//! yq, a scalar `--- xy` if left), and every later marker the pushed-back text starts with.
//! [`glue_after_leading_marker_text`] returns the bytes with those spans cut out.
//!
//! What it leaves alone, because yq's own loop does:
//!
//! - a marker after the first content line (`a: 1⏎--- x⏎y` is `x y`), since the loop has
//!   stopped by then;
//! - a bare `---` line, which keeps its break;
//! - a lone `\r` break, since yq splits its lines on `\n` only (`--- x␍y` is `x y`).

#[cfg(not(test))]
use alloc::{string::String, vec::Vec};

/// Go's `\s` in `regexp` (RE2, ASCII only): space, tab, line feed, form feed, carriage return.
fn is_re2_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | 0x0c | b'\r')
}

/// Whether a line that starts with `first` can be one yq's loop sets aside (white space, `#`,
/// `%YAML`, `---`, or a non-ASCII byte, which may start Unicode white space such as U+00A0).
/// Every other first byte makes the line content, and the loop ends there, so an input that
/// starts on one needs neither a scan nor a copy of its first line. The one definition of the
/// early exit in [`glue_after_leading_marker_text`] and of its test.
fn may_start_header_line(first: u8) -> bool {
    is_re2_space(first) || matches!(first, b'#' | b'%' | b'-' | 0x0b) || first >= 0x80
}

/// What yq's loop does with one line (newline already removed).
enum Line {
    /// `^\s*---\s*$` on the trimmed line: set aside whole, keeps its break.
    Separator,
    /// `^\s*---\s+` on the line: `ws` bytes of blanks, the marker, then blanks up to `end`, where
    /// the remainder starts. The remainder is pushed back without a break.
    MarkerWithText { ws: usize, end: usize },
    /// A comment, a `%YAML` directive or a blank line: set aside whole.
    Header,
    /// Anything else: the head of the input ends here.
    Content,
}

fn classify(line: &[u8]) -> Line {
    // A marker with text after it is settled from the bytes around the marker alone (#6963): a
    // line of `--- --- --- ... a` is one such line per marker, each the rest of the one before, so
    // reading all of it for every marker (the trim below) made the run quadratic. The text that
    // follows the blanks cannot make the line a bare `---` (the first case below) unless it
    // starts with white space of Unicode that RE2's `\s` does not name, which takes the full
    // path.
    let marker = leading_marker(line);
    if let Some((ws, end)) = marker {
        if end < line.len() && !starts_with_unicode_whitespace(&line[end..]) {
            return Line::MarkerWithText { ws, end };
        }
    }
    #[cfg(test)]
    FULL_CLASSIFICATIONS.with(|bytes| bytes.set(bytes.get() + line.len()));
    // Go trims by Unicode white space, which is `char::is_whitespace`. Once per line.
    let text = String::from_utf8_lossy(line);
    let trimmed = text.trim();
    if trimmed == "---" {
        return Line::Separator;
    }
    if let Some((ws, end)) = marker {
        return Line::MarkerWithText { ws, end };
    }
    let ws = line.iter().take_while(|&&b| is_re2_space(b)).count();
    if line[ws..].starts_with(b"#") || line[ws..].starts_with(b"%YAML") || trimmed.is_empty() {
        return Line::Header;
    }
    Line::Content
}

/// `^\s*---\s+` on the line (RE2's `\s`): the bytes of white space before the marker and the offset
/// where the white space after it ends, where the remainder starts.
fn leading_marker(line: &[u8]) -> Option<(usize, usize)> {
    let ws = line.iter().take_while(|&&b| is_re2_space(b)).count();
    if !line[ws..].starts_with(b"---") || !line.get(ws + 3).copied().is_some_and(is_re2_space) {
        return None;
    }
    let end = ws
        + 3
        + line[ws + 3..]
            .iter()
            .take_while(|&&b| is_re2_space(b))
            .count();
    Some((ws, end))
}

#[cfg(test)]
thread_local! {
    /// The bytes [`classify`] has read in full (the lossy conversion and trim) on this thread: what
    /// a run of markers on one line must not make grow with the run (#6963).
    static FULL_CLASSIFICATIONS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}

/// Whether the first character of `bytes` is Unicode white space (`char::is_whitespace`, which
/// is what Go's trim uses). An invalid byte sequence reads as U+FFFD, which is not.
fn starts_with_unicode_whitespace(bytes: &[u8]) -> bool {
    String::from_utf8_lossy(&bytes[..bytes.len().min(4)])
        .chars()
        .next()
        .is_some_and(char::is_whitespace)
}

/// The spans of `text` that yq's stream no longer holds, in no particular order and possibly
/// overlapping: the lost line breaks (a `\n` or a `\r\n`), the blanks before the first marker,
/// and the later markers of a pushed-back line.
fn cuts(text: &[u8]) -> Vec<core::ops::Range<usize>> {
    let mut cuts = Vec::new();
    // The unread input is `line[from..]` (the pushed-back remainder of a marker line, followed by
    // the physical line read after it), whose bytes sit at `at[from..]` in `text` (not always
    // contiguously: a cut break lies between two pieces), followed by `text[pos..]`. A marker
    // moves `from` past itself instead of copying the remainder out (#6963).
    let mut pos = 0;
    let mut line: Vec<u8> = Vec::new();
    let mut at: Vec<usize> = Vec::new();
    let mut from = 0;
    let mut kept_marker = false;
    loop {
        let rest = &text[pos..];
        if from == line.len() && rest.is_empty() {
            break;
        }
        // `ReadString('\n')` on the unread input.
        let (physical, break_at) = match rest.iter().position(|&b| b == b'\n') {
            Some(nl) => (&rest[..nl], Some(pos + nl)),
            None => (rest, None),
        };
        let merged = from < line.len();
        if !merged {
            line.clear();
            at.clear();
            from = 0;
        }
        line.extend_from_slice(physical);
        at.extend(pos..pos + physical.len());
        // The `\r` of a `\r\n` is the last byte of the physical part (the pending part never ends
        // in one: a remainder is cut from a line whose `\r\n` was already taken off).
        let break_start = if break_at.is_some() && line[from..].last() == Some(&b'\r') {
            line.pop();
            at.pop();
            break_at.map(|nl| nl - 1)
        } else {
            break_at
        };
        pos += physical.len() + usize::from(break_at.is_some());
        match classify(&line[from..]) {
            Line::Separator | Line::Header => {
                from = line.len();
            }
            Line::MarkerWithText { ws, end } => {
                // A break with nothing after it glues nothing on: it stays, as the bytes read
                // the same either way.
                if let (Some(start), Some(nl)) = (break_start, break_at) {
                    if nl + 1 < text.len() {
                        cuts.push(start..nl + 1);
                    }
                }
                if merged || kept_marker {
                    // A marker the pushed-back text starts with: yq strips it too.
                    cuts.push(at[from]..at[from + end - 1] + 1);
                } else {
                    // The first marker stays; the blanks before it are not in yq's stream.
                    kept_marker = true;
                    if ws > 0 {
                        cuts.push(at[from]..at[from + ws - 1] + 1);
                    }
                }
                from += end;
            }
            Line::Content => break,
        }
    }
    cuts
}

/// `text` with what yq's `--header-preprocess` drops after a leading `--- <text>` line cut out
/// (#6276), or `None` when it drops nothing, which is every input that does not begin with
/// such a marker line.
pub fn glue_after_leading_marker_text(text: &[u8]) -> Option<Vec<u8>> {
    // The overwhelmingly common input starts on its content (`a: 1`, `{`, `[`, `"`): one byte
    // settles it.
    if !text.first().copied().is_some_and(may_start_header_line) {
        return None;
    }
    let mut cuts = cuts(text);
    if cuts.is_empty() {
        return None;
    }
    crate::util::sort::sort_slice_by_key(&mut cuts, |span| span.start);
    let mut out = Vec::with_capacity(text.len());
    let mut from = 0;
    for span in cuts {
        // Spans can overlap (a marker straddling a cut break); `from` only moves forward.
        if span.start > from {
            out.extend_from_slice(&text[from..span.start]);
        }
        from = from.max(span.end);
    }
    out.extend_from_slice(&text[from..]);
    Some(out)
}

/// Byte offset where yq's `--header-preprocess` slurp stops on `text` (#8804): everything before
/// this offset is consumed by yq's header loop before go-yaml scans the stream, so disallowed
/// control bytes in `text[..end]` are accepted by yq.
///
/// Expects `text` as handed to [`YamlIndex::build_yq`](crate::yaml::YamlIndex::build_yq) — i.e.,
/// after [`glue_after_leading_marker_text`] has already run when invoked from `succinctly yq`,
/// `from_yaml`, or `env()`. When a line opens with `--- <text>`, its marker and surrounding RE2
/// whitespace are set aside and the remainder on that same line is re-classified (without re-gluing
/// the next physical line a second time: `--- # c\na: 1\n\x01\nb: 2\n` glues once to
/// `--- # ca: 1\n\x01\nb: 2\n`, and `\x01` on line 2 must remain body content, matching yq).
pub(crate) fn slurped_header_end(text: &[u8]) -> usize {
    // Same one-byte fast exit as `glue_after_leading_marker_text`: any other first byte opens
    // a content line immediately, so yq's header slurp consumes 0 bytes.
    if !text.first().copied().is_some_and(may_start_header_line) {
        return 0;
    }
    let mut pos = 0;
    while pos < text.len() {
        let rest = &text[pos..];
        let (raw_line, next_pos, has_nl) = match rest.iter().position(|&b| b == b'\n') {
            Some(nl) => (&rest[..nl], pos + nl + 1, true),
            None => (rest, text.len(), false),
        };
        let line = if has_nl {
            raw_line.strip_suffix(b"\r").unwrap_or(raw_line)
        } else {
            raw_line
        };
        let mut from = 0;
        loop {
            match classify(&line[from..]) {
                Line::Separator | Line::Header => {
                    pos = next_pos;
                    break;
                }
                Line::MarkerWithText { end, .. } => {
                    from += end;
                }
                Line::Content => {
                    return pos + from;
                }
            }
        }
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn glued(text: &str) -> String {
        match glue_after_leading_marker_text(text.as_bytes()) {
            Some(bytes) => String::from_utf8(bytes).unwrap(),
            None => text.to_owned(),
        }
    }

    /// The implementation before #6963, kept as the reference [`cuts`] must agree with: it copied
    /// the pushed-back remainder out of the line for every marker, which made a run of markers on
    /// one line quadratic.
    fn cuts_reference(text: &[u8]) -> Vec<core::ops::Range<usize>> {
        fn classify_reference(line: &[u8]) -> Line {
            let text = String::from_utf8_lossy(line);
            let trimmed = text.trim();
            if trimmed == "---" {
                return Line::Separator;
            }
            let mut ws = 0;
            while line.get(ws).copied().is_some_and(is_re2_space) {
                ws += 1;
            }
            if line[ws..].starts_with(b"---") && line.get(ws + 3).copied().is_some_and(is_re2_space)
            {
                let mut end = ws + 3;
                while line.get(end).copied().is_some_and(is_re2_space) {
                    end += 1;
                }
                return Line::MarkerWithText { ws, end };
            }
            if line[ws..].starts_with(b"#")
                || line[ws..].starts_with(b"%YAML")
                || trimmed.is_empty()
            {
                return Line::Header;
            }
            Line::Content
        }
        let mut cuts = Vec::new();
        let mut pos = 0;
        let mut pending: Vec<u8> = Vec::new();
        let mut pending_at: Vec<usize> = Vec::new();
        let mut kept_marker = false;
        loop {
            let rest = &text[pos..];
            if pending.is_empty() && rest.is_empty() {
                break;
            }
            let (physical, break_at) = match rest.iter().position(|&b| b == b'\n') {
                Some(nl) => (&rest[..nl], Some(pos + nl)),
                None => (rest, None),
            };
            let merged = !pending.is_empty();
            let mut line = core::mem::take(&mut pending);
            let mut at = core::mem::take(&mut pending_at);
            line.extend_from_slice(physical);
            at.extend(pos..pos + physical.len());
            let break_start = if break_at.is_some() && line.last() == Some(&b'\r') {
                line.pop();
                at.pop();
                break_at.map(|nl| nl - 1)
            } else {
                break_at
            };
            pos += physical.len() + usize::from(break_at.is_some());
            match classify_reference(&line) {
                Line::Separator | Line::Header => {}
                Line::MarkerWithText { ws, end } => {
                    if let (Some(start), Some(nl)) = (break_start, break_at) {
                        if nl + 1 < text.len() {
                            cuts.push(start..nl + 1);
                        }
                    }
                    if merged || kept_marker {
                        cuts.push(at[0]..at[end - 1] + 1);
                    } else {
                        kept_marker = true;
                        if ws > 0 {
                            cuts.push(at[0]..at[ws - 1] + 1);
                        }
                    }
                    pending = line.split_off(end);
                    pending_at = at.split_off(end);
                }
                Line::Content => break,
            }
        }
        cuts
    }

    /// #6963: `cuts` answers what the copying implementation answered, for every input of up to
    /// five of the pieces a header line is made of: markers, white space RE2 names and white space
    /// only Unicode does (U+00A0, U+0085, U+3000, a vertical tab), both kinds of break, a comment,
    /// a directive, content, and an invalid byte.
    #[test]
    fn cuts_agree_with_the_copying_implementation_on_every_short_header_6963() {
        let pieces: [&[u8]; 13] = [
            b"---",
            b" ",
            b"\t",
            b"\n",
            b"\r\n",
            b"a",
            b"#",
            b"%YAML",
            "\u{a0}".as_bytes(),
            "\u{85}".as_bytes(),
            "\u{3000}".as_bytes(),
            b"\x0b",
            b"\xff",
        ];
        let mut inputs = 0usize;
        let mut stack: Vec<usize> = Vec::new();
        // Every sequence of 0..=5 pieces, depth-first.
        fn walk(pieces: &[&[u8]], stack: &mut Vec<usize>, depth: usize, inputs: &mut usize) {
            let text: Vec<u8> = stack
                .iter()
                .flat_map(|&i| pieces[i].iter().copied())
                .collect();
            assert_eq!(cuts(&text), cuts_reference(&text), "input: {text:?}");
            *inputs += 1;
            if depth == 5 {
                return;
            }
            for i in 0..pieces.len() {
                stack.push(i);
                walk(pieces, stack, depth + 1, inputs);
                stack.pop();
            }
        }
        walk(&pieces, &mut stack, 0, &mut inputs);
        assert_eq!(
            inputs, 402_234,
            "1 + 13 + 13^2 + 13^3 + 13^4 + 13^5 sequences"
        );
    }

    /// #6963: a run of markers on one line reads nothing in full per marker. The quadratic form
    /// converted and trimmed the rest of the line for every marker (about 40 GB of bytes at this
    /// size, minutes); this counts the bytes [`classify`] reads in full, which stay the length of
    /// the last line, not the run.
    #[test]
    fn a_long_run_of_markers_on_one_line_stays_linear_6963() {
        for markers in [1_000_usize, 100_000] {
            let mut text = "--- ".repeat(markers).into_bytes();
            text.extend_from_slice(b"a\n");
            FULL_CLASSIFICATIONS.with(|bytes| bytes.set(0));
            let glued = glue_after_leading_marker_text(&text).expect("the markers are cut");
            // The first marker stays; every later one is cut with the blanks after it.
            assert_eq!(glued, b"--- a\n", "{markers} markers");
            let read_in_full = FULL_CLASSIFICATIONS.with(core::cell::Cell::get);
            assert!(
                read_in_full < 100,
                "{markers} markers read {read_in_full} bytes in full"
            );
        }
    }

    #[test]
    fn marker_text_joins_the_next_line() {
        assert_eq!(glued("--- x\ny\n"), "--- xy\n");
        assert_eq!(glued("--- x\n\ty\n"), "--- x\ty\n");
        assert_eq!(glued("--- x\n  y\n"), "--- x  y\n");
        assert_eq!(glued("--- x\n\ny\n"), "--- x\ny\n");
        assert_eq!(glued("--- [a, x\ny]\n"), "--- [a, xy]\n");
    }

    #[test]
    fn crlf_is_cut_as_a_pair() {
        assert_eq!(glued("--- x\r\ny\r\n"), "--- xy\r\n");
    }

    #[test]
    fn a_lone_cr_is_not_a_break_to_yq() {
        assert_eq!(glued("--- x\ry\r"), "--- x\ry\r");
    }

    #[test]
    fn a_comment_remainder_swallows_the_next_line_into_the_comment() {
        assert_eq!(glued("--- # c\nx\ny\n"), "--- # cx\ny\n");
        assert_eq!(glued("--- # c\na: 1\nb: 2\n"), "--- # ca: 1\nb: 2\n");
    }

    #[test]
    fn a_header_before_the_marker_does_not_stop_the_loop() {
        assert_eq!(glued("# c\n--- x\ny\n"), "# c\n--- xy\n");
        assert_eq!(glued("\n--- x\ny\n"), "\n--- xy\n");
        assert_eq!(glued("%YAML 1.2\n--- x\ny\n"), "%YAML 1.2\n--- xy\n");
        assert_eq!(glued("---\n--- x\ny\n"), "---\n--- xy\n");
    }

    #[test]
    fn a_remainder_that_is_a_marker_is_stripped_and_loses_the_next_break_too() {
        assert_eq!(glued("--- --- x\ny\nz\n"), "--- xyz\n");
        // The second marker's blanks come from the next line.
        assert_eq!(glued("--- ---\n x\ny\n"), "--- xy\n");
    }

    #[test]
    fn blanks_before_the_first_marker_are_not_in_yqs_stream() {
        assert_eq!(glued("  --- x\ny\n"), "--- xy\n");
        assert_eq!(glued("\t--- x\n  y\n"), "--- x  y\n");
        assert_eq!(glued("# c\n  --- x\ny\n"), "# c\n--- xy\n");
    }

    #[test]
    fn a_glued_line_that_is_not_header_ends_the_loop() {
        assert_eq!(glued("--- x\n--- y\nz\n"), "--- x--- y\nz\n");
        assert_eq!(glued("--- x\ny\n--- z\nw\n"), "--- xy\n--- z\nw\n");
    }

    #[test]
    fn inputs_without_a_leading_marker_text_are_untouched() {
        for text in [
            "",
            "x\ny\n",
            "---\nx\ny\n",
            "--- \nx\ny\n",
            "a: 1\n--- x\ny\n",
            "---x\ny\n",
            "# c\na: 1\n--- x\ny\n",
            "--- x",
            "--- x\n",
        ] {
            assert_eq!(glued(text), text, "{text:?}");
        }
    }

    /// The first-byte early exit must never skip an input the loop would cut from: after a first
    /// byte it declines, the first line is content, so the marker line behind it is never read.
    #[test]
    fn the_first_byte_early_exit_agrees_with_the_loop() {
        for first in 0u8..=255 {
            let text = [&[first, b'\n'][..], b"--- x\ny\n"].concat();
            if !may_start_header_line(first) {
                assert!(cuts(&text).is_empty(), "first byte {first:#x}");
            }
        }
        // A header line that is not a marker, then a marker line: the loop still finds it.
        assert_eq!(glued("%YAML 1.2\n--- x\ny\n"), "%YAML 1.2\n--- xy\n");
        assert_eq!(glued("\u{a0}\n--- x\ny\n"), "\u{a0}\n--- xy\n");
        assert_eq!(glued("\u{b}\n--- x\ny\n"), "\u{b}\n--- xy\n");
    }

    #[test]
    fn a_marker_text_without_a_following_line_loses_nothing() {
        assert!(glue_after_leading_marker_text(b"--- x").is_none());
        assert!(glue_after_leading_marker_text(b"--- x\n").is_none());
        assert!(glue_after_leading_marker_text(b"--- x\r\n").is_none());
    }

    /// #8804: `slurped_header_end` (paired with `glue_after_leading_marker_text` on raw yq input)
    /// matches `yq v4.53.3`'s header slurp across comments, `%YAML` vs `%TAG`, `\x0b`/`\x0c`,
    /// `--- # c` glued lines, `--- --- \x0b`, CRLF, lone CR, and BOM-prefixed lines.
    #[test]
    fn slurped_header_end_matches_yq_header_preprocess_8804() {
        let body_after_header = |raw: &[u8]| -> Vec<u8> {
            let glued = glue_after_leading_marker_text(raw);
            let text = glued.as_deref().unwrap_or(raw);
            let end = slurped_header_end(text);
            text[end..].to_vec()
        };

        // Accepted by yq v4.53.3: offending control byte lies entirely before `slurped_header_end`.
        let accepted: &[(&[u8], &[u8])] = &[
            (b"# \x01\na: 1\n", b"a: 1\n"),
            (b"# \x01\n", b""),
            (b"---\n# \x01\na: 1\n", b"a: 1\n"),
            (b"--- # c\n\x01\na: 1\n", b"a: 1\n"),
            (b"--- # c\na: \x01\nb: 2\n", b"b: 2\n"),
            (b"--- # c\x01\na: 1\n", b""),
            (b"--- # c\n\x0b\na: 1\n", b"a: 1\n"),
            (b"--- \x0b\na: 1\n", b"a: 1\n"),
            (b"--- \x0c\na: 1\n", b"a: 1\n"),
            (b"\x0b\na: 1\n", b"a: 1\n"),
            (b"\x0c\na: 1\n", b"a: 1\n"),
            (b"---\x0c a: 1\n", b"a: 1\n"),
            (b"--- \x0c a: 1\n", b"a: 1\n"),
            (b"\x0c--- a: 1\n", b"a: 1\n"),
            (b"--- --- \x0c\na: 1\n", b"a: 1\n"),
            (b"---  # \x01\na: 1\n", b""),
            (b"--- # \x01", b""),
            (b"--- --- # c\n\x01\na: 1\n", b""),
            (b"%YAML 1.2 \x01\na: 1\n", b"a: 1\n"),
            (b"# \x01\ra: 1\n", b""),
            (b"--- # c\r\x01\na: 1\n", b""),
            (b"---\r\n# \x01\r\na: 1\r\n", b"a: 1\r\n"),
        ];
        for &(raw, want_body) in accepted {
            assert_eq!(body_after_header(raw), want_body, "raw={raw:?}");
        }

        // Rejected by yq v4.53.3: offending control byte stays in `text[header_end..]`.
        let rejected: &[(&[u8], &[u8])] = &[
            (b"a: \x01\n", b"a: \x01\n"),
            (b"--- --- \x0b\na: 1\n", b"\x0ba: 1\n"),
            (b"--- # c\na: 1\n\x01\nb: 2\n", b"\x01\nb: 2\n"),
            (b"--- # c\n\x01\n\x02\na: 1\n", b"\x02\na: 1\n"),
            (b"--- x\n\x01\n", b"x\x01\n"),
            (b"--- \x01\na: 1\n", b"\x01a: 1\n"),
            (b"--- \x01", b"\x01"),
            (b"---\x0b a: 1\n", b"---\x0b a: 1\n"),
            (b"--- \x0b a: 1\n", b"\x0b a: 1\n"),
            (b"\x0b--- a: 1\n", b"\x0b--- a: 1\n"),
            (
                b"%TAG !e! tag:ex \x01\n---\na: 1\n",
                b"%TAG !e! tag:ex \x01\n---\na: 1\n",
            ),
            (b"\xef\xbb\xbf# \x01\na: 1\n", b"\xef\xbb\xbf# \x01\na: 1\n"),
            (b"\x0b\ra: 1\n", b"\x0b\ra: 1\n"),
            (b"\x0c\ra: 1\n", b"\x0c\ra: 1\n"),
            (b" \r\x01\n", b" \r\x01\n"),
        ];
        for &(raw, want_body) in rejected {
            assert_eq!(body_after_header(raw), want_body, "raw={raw:?}");
        }

        assert_eq!(slurped_header_end(b""), 0);
        assert_eq!(slurped_header_end(b"a: 1\n"), 0);
    }
}
