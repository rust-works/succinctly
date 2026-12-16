//! The presentation gate of ADR-0030 P2 (#5429): whether the value being built may be printed as
//! YAML with the presentation of the nodes it was copied from, and the [`SrcRef`] stamps that name
//! those nodes.
//!
//! The yq runner opens the gate ([`enter`]) for one document's evaluation, and only where the
//! output is YAML, the run is a read (a write reconciles its own presentation by position), and so
//! the result's presentation tree would otherwise be empty. Nothing else opens it, so jq mode and
//! `-o=json` never stamp. Inside the gate a builder that copies document nodes into an owned array
//! asks [`stamp`] for each node's handle: O(1), the cursor's balanced-parentheses position. Nothing
//! is resolved until output, where a node with nothing to say resolves to the empty tree.
//!
//! A node whose own lines cannot hold presentation ([`may_hold_presentation_in`]) is not stamped,
//! so plain YAML builds no trees. The YAML index reads its text in 4 KB blocks, each once, and a
//! node whose lines span plain blocks only is passed without reading them, so a small copy out of a
//! large document reads little, and a document with one header comment reads its text once
//! (`YamlIndex::may_hold_presentation`).
//! The filter may answer a false positive (time), never a false negative (presentation
//! dropped): it counts the spellings yq keeps that no mark byte announces, `True`/`FALSE` and the
//! empty null of `a:`.
//!
//! A handle is resolved only against the document whose gate made it ([`resolve`]): one stamped
//! in another document's evaluation, or under a gate a nested evaluation opened, answers `None`,
//! and its node keeps no presentation (today's behaviour) rather than another document's.
//!
//! **Internal and unstable**, as [`NodeSource`](super::NodeSource) is.

use super::value::SrcRef;

/// Whether `text` may spell presentation that a copied node carries and its value does not.
///
/// That is a mark byte: a comment (`#`), quoting (`'`, `"`), a flow collection (`[`, `{`, `]`, `}`), a block
/// scalar (`|`, `>`), an anchor or alias (`&`, `*`), a tag (`!`), an explicit key or a directive
/// (`?`, `%`), a merge key (`<`), a document marker (`--`); a spelling the value does not keep
/// (`~`, an `N` before `u` for `Null`/`NULL`, a `T` before `r` and an `F` before `a` for
/// `True`/`TRUE`/`False`/`FALSE`); or an empty value (a key or a dash with nothing after it). Every other spelling
/// yq keeps (`0x1F`, `1e3`, `+5`, `.inf`) the value itself keeps.
pub fn may_hold_presentation(text: &[u8]) -> bool {
    may_hold_presentation_in(text, 0, text.len())
}

/// [`may_hold_presentation`] for the lines of `text` in `from..to`, the copied node's own.
///
/// A small copy out of a large plain document reads only its own lines. An empty value on the
/// last line is judged by the line after it, wherever that is.
pub fn may_hold_presentation_in(text: &[u8], from: usize, to: usize) -> bool {
    // A fixed-size block is tested without a branch per byte, which the compiler vectorizes
    // (about 0.1 ns a byte on an Apple M-series core). Each byte is tested with the one after it:
    // for a mark, and for a line end that may close an empty value, whose line is then read.
    const BLOCK: usize = 64;
    let to = to.min(text.len());
    let mut start = from.min(to);
    #[cfg(target_arch = "aarch64")]
    {
        let (found, done) = neon::scan(text, start, to);
        if found {
            return true;
        }
        start = done;
    }
    while start + BLOCK < to {
        let block = &text[start..start + BLOCK];
        let next = &text[start + 1..=start + BLOCK];
        let mut hit = 0u8;
        let mut ends = [0u8; BLOCK];
        for ((&b, &after), end) in block.iter().zip(next).zip(&mut ends) {
            hit |= u8::from(is_mark(b, after));
            *end = u8::from(may_end_empty(b, after));
        }
        if hit != 0 {
            return true;
        }
        // The line ends found, eight flags to a word, so a word with none is passed at once.
        for (group, flags) in ends.chunks_exact(8).enumerate() {
            let mut word = u64::from_le_bytes(flags.try_into().unwrap_or([0; 8]));
            while word != 0 {
                let byte = word.trailing_zeros() / 8;
                if empty_value_line_ends_at(text, start + group * 8 + byte as usize + 1) {
                    return true;
                }
                word &= !(0xff << (byte * 8));
            }
        }
        start += BLOCK;
    }
    (start..to).any(|at| {
        let after = text.get(at + 1).copied().unwrap_or(b'\n');
        is_mark(text[at], after)
            || (may_end_empty(text[at], after) && empty_value_line_ends_at(text, at + 1))
    })
}

/// The block loop of [`may_hold_presentation_in`] on NEON (#5429): 64 bytes at a time, each byte
/// classified with the one after it by two nibble lookups each, which answer exactly what
/// [`is_mark`] and [`may_end_empty`] answer (`neon_classes_match_the_scalar_predicates` holds them
/// to it over every byte pair). A mark found ends the scan; a line end that may close an empty
/// value has its line read by [`empty_value_line_ends_at`], as the portable loop does.
#[cfg(target_arch = "aarch64")]
#[allow(unsafe_code)] // ARM64 NEON SIMD intrinsics
mod neon {
    use super::empty_value_line_ends_at;
    use core::arch::aarch64::{
        uint8x16_t, vandq_u8, vdupq_n_u8, vget_lane_u64, vld1q_u8, vmaxvq_u8, vorrq_u8, vqtbl1q_u8,
        vreinterpret_u64_u8, vreinterpretq_u16_u8, vshrn_n_u16, vshrq_n_u8, vtstq_u8,
    };

    /// Bits of a byte's class, by its low nibble (`LO_*`) and its high nibble (`HI_*`); a byte is
    /// in a class where the two agree. `C1`: a mark byte by itself (bits 0-3, one per high
    /// nibble's set of low nibbles), or the first byte of a mark pair (bits 4-7: `-`, `N`, `T`,
    /// `F`). `N`: the byte after, as the second of each pair (bits 4-7: `-` or a CR, `u`/`U`,
    /// `r`/`R`, `a`/`A`) and as a line end (bit 0: LF or CR). `E`: a byte that may end a line
    /// with an empty value (`' '` or `-`, `:`, a tab).
    pub(super) const LO_C1: [u8; 16] = lo_c1();
    pub(super) const HI_C1: [u8; 16] = [
        0, 0, 0x11, 0x02, 0xA0, 0x44, 0, 0x08, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    pub(super) const LO_N: [u8; 16] = [
        0, 0x80, 0x40, 0, 0, 0x20, 0, 0, 0, 0, 0x01, 0, 0, 0x11, 0, 0,
    ];
    pub(super) const HI_N: [u8; 16] = [
        0x11, 0, 0x10, 0, 0x80, 0x60, 0x80, 0x60, 0, 0, 0, 0, 0, 0, 0, 0,
    ];
    pub(super) const LO_E: [u8; 16] = [0x01, 0, 0, 0, 0, 0, 0, 0, 0, 0x04, 0x02, 0, 0, 0x01, 0, 0];
    pub(super) const HI_E: [u8; 16] = [0x04, 0, 0x01, 0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];

    const fn lo_c1() -> [u8; 16] {
        let mut lo = [0u8; 16];
        // `!"#%&'*` under high nibble 2.
        let two = [0x1, 0x2, 0x3, 0x5, 0x6, 0x7, 0xA];
        let mut i = 0;
        while i < two.len() {
            lo[two[i]] |= 0x01;
            i += 1;
        }
        // `<>?` under 3, `[]` under 5, `{|}~` under 7.
        lo[0xC] |= 0x02 | 0x08;
        lo[0xE] |= 0x02 | 0x08;
        lo[0xF] |= 0x02;
        lo[0xB] |= 0x04 | 0x08;
        lo[0xD] |= 0x04 | 0x08;
        // The first bytes of the pairs: `-` (0x2D), `N` (0x4E), `T` (0x54), `F` (0x46).
        lo[0xD] |= 0x10;
        lo[0xE] |= 0x20;
        lo[0x4] |= 0x40;
        lo[0x6] |= 0x80;
        lo
    }

    /// One byte's classes from its two nibble lookups.
    #[inline(always)]
    fn class(lo: uint8x16_t, hi: uint8x16_t, low: uint8x16_t, high: uint8x16_t) -> uint8x16_t {
        // SAFETY: NEON is part of the aarch64 baseline; the lookups read only their registers.
        unsafe { vandq_u8(vqtbl1q_u8(lo, low), vqtbl1q_u8(hi, high)) }
    }

    /// The 16 bytes at `at` of `text`, each with the byte after it: lanes holding a mark, and
    /// lanes that may end a line holding an empty value. The caller keeps `at + 16 < text.len()`.
    #[inline(always)]
    fn chunk(text: &[u8], at: usize, tables: &[uint8x16_t; 6]) -> (uint8x16_t, uint8x16_t) {
        debug_assert!(at + 16 < text.len());
        // SAFETY: both loads read 16 bytes inside `text` (`at + 17 <= text.len()`).
        unsafe {
            let c = vld1q_u8(text.as_ptr().add(at));
            let n = vld1q_u8(text.as_ptr().add(at + 1));
            let nibble = vdupq_n_u8(0x0F);
            let (c_lo, c_hi) = (vandq_u8(c, nibble), vshrq_n_u8::<4>(c));
            let (n_lo, n_hi) = (vandq_u8(n, nibble), vshrq_n_u8::<4>(n));
            let c1 = class(tables[0], tables[1], c_lo, c_hi);
            let after = class(tables[2], tables[3], n_lo, n_hi);
            // A mark byte by itself, or a pair's first byte followed by its own second.
            let mark = vandq_u8(c1, vorrq_u8(after, nibble));
            let end = vandq_u8(
                class(tables[4], tables[5], c_lo, c_hi),
                vtstq_u8(after, vdupq_n_u8(0x01)),
            );
            (mark, end)
        }
    }

    /// One bit in four per lane of `lanes` that is not zero, lane 0 lowest.
    #[inline(always)]
    fn lane_mask(lanes: uint8x16_t) -> u64 {
        // SAFETY: register-only NEON operations.
        unsafe {
            let set = vtstq_u8(lanes, lanes);
            vget_lane_u64::<0>(vreinterpret_u64_u8(vshrn_n_u16::<4>(vreinterpretq_u16_u8(
                set,
            ))))
        }
    }

    /// Scans `text[start..to]` in 64-byte blocks while one more byte follows the block: whether a
    /// mark or an empty value was found, and where the scan stopped otherwise.
    pub(super) fn scan(text: &[u8], mut start: usize, to: usize) -> (bool, usize) {
        const BLOCK: usize = 64;
        // SAFETY: loads of constant tables.
        let tables = unsafe {
            [
                vld1q_u8(LO_C1.as_ptr()),
                vld1q_u8(HI_C1.as_ptr()),
                vld1q_u8(LO_N.as_ptr()),
                vld1q_u8(HI_N.as_ptr()),
                vld1q_u8(LO_E.as_ptr()),
                vld1q_u8(HI_E.as_ptr()),
            ]
        };
        while start + BLOCK < to {
            let (m0, e0) = chunk(text, start, &tables);
            let (m1, e1) = chunk(text, start + 16, &tables);
            let (m2, e2) = chunk(text, start + 32, &tables);
            let (m3, e3) = chunk(text, start + 48, &tables);
            // SAFETY: register-only NEON operations.
            let (marks, ends) = unsafe {
                (
                    vmaxvq_u8(vorrq_u8(vorrq_u8(m0, m1), vorrq_u8(m2, m3))),
                    vmaxvq_u8(vorrq_u8(vorrq_u8(e0, e1), vorrq_u8(e2, e3))),
                )
            };
            if marks != 0 {
                return (true, start);
            }
            if ends != 0 {
                for (group, lanes) in [e0, e1, e2, e3].into_iter().enumerate() {
                    let mut mask = lane_mask(lanes);
                    while mask != 0 {
                        let lane = mask.trailing_zeros() as usize / 4;
                        if empty_value_line_ends_at(text, start + group * 16 + lane + 1) {
                            return (true, start);
                        }
                        mask &= !(0xF << (lane * 4));
                    }
                }
            }
            start += BLOCK;
        }
        (false, start)
    }
}

/// Whether byte `b`, followed by `next`, is one [`may_hold_presentation`] looks for. Bitwise on
/// purpose: a short-circuiting `||` is a branch per byte, which the block loop must not have.
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)]
fn is_mark(b: u8, next: u8) -> bool {
    let next = next | 0x20;
    (b == b'#')
        | (b == b'\'')
        | (b == b'"')
        | (b == b'[')
        | (b == b'{')
        | (b == b']')
        | (b == b'}')
        | (b == b'|')
        | (b == b'>')
        | (b == b'&')
        | (b == b'*')
        | (b == b'!')
        | (b == b'~')
        | (b == b'?')
        | (b == b'%')
        | (b == b'<')
        | ((b == b'-') & (next == (b'-' | 0x20)))
        | ((b == b'N') & (next == b'u'))
        | ((b == b'T') & (next == b'r'))
        | ((b == b'F') & (next == b'a'))
}

/// Whether `b` is the last byte of a line, before `next`, that may end in an empty value: a `:`,
/// a `-`, or trailing blanks (which [`empty_value_line_ends_at`] looks past).
#[inline(always)]
#[allow(clippy::needless_bitwise_bool)]
fn may_end_empty(b: u8, next: u8) -> bool {
    ((next == b'\n') | (next == b'\r')) & ((b == b':') | (b == b'-') | (b == b' ') | (b == b'\t'))
}

/// Whether the line of block-style `text` (one with no mark byte, so no flow, quoting or comment)
/// that ends at `end` holds an empty value: it ends in `:` (a key) or is only dashes (an item),
/// and no line indented past the key or the last dash follows, nor, for a key, a `-` item at the
/// key's own column, which is the key's sequence. Anything it is unsure of answers `true`.
fn empty_value_line_ends_at(text: &[u8], end: usize) -> bool {
    // Past the trailing blanks: only a line ending in `:` or `-` can hold an empty value, which
    // most lines a trailing blank or a `-` ends are told by this byte alone.
    let mut last = end;
    while last > 0 && matches!(text[last - 1], b' ' | b'\t' | b'\r') {
        last -= 1;
    }
    if !matches!(last.checked_sub(1).map(|at| text[at]), Some(b':' | b'-')) {
        return false;
    }
    let start = text[..last]
        .iter()
        .rposition(|&b| b == b'\n')
        .map_or(0, |at| at + 1);
    let line = &text[start..last];
    // The column of the key or the item's content, past the dashes that open items on it.
    let mut col = line.iter().take_while(|&&b| b == b' ').count();
    let mut last_dash = None;
    while line.get(col) == Some(&b'-') && matches!(line.get(col + 1), None | Some(b' ')) {
        last_dash = Some(col);
        col += 1;
        col += line[col..].iter().take_while(|&&b| b == b' ').count();
    }
    let (column, key) = if col >= line.len() {
        match last_dash {
            Some(dash) => (dash, false),
            None => return false,
        }
    } else if line.ends_with(b":") {
        (col, true)
    } else {
        return false;
    };
    // The next line with anything on it, read only as far as its indentation and the byte after
    // a dash there: a line end stops every read below.
    let mut at = end;
    let next = loop {
        let Some(nl) = text[at..].iter().position(|&b| b == b'\n') else {
            return true;
        };
        let from = at + nl + 1;
        let first = from
            + text[from..]
                .iter()
                .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r'))
                .count();
        match text.get(first) {
            None => return true,
            Some(b'\n') => at = first,
            Some(_) => break &text[from..],
        }
    };
    let indent = next.iter().take_while(|&&b| b == b' ').count();
    let holds_value = indent > column
        || (key
            && indent == column
            && next.get(indent) == Some(&b'-')
            && matches!(next.get(indent + 1), None | Some(b' ' | b'\r' | b'\n')));
    !holds_value
}

#[cfg(feature = "std")]
mod imp {
    use super::SrcRef;
    use std::cell::Cell;

    /// The open gate: its document slot, and the document token of the index it was opened for.
    #[derive(Clone, Copy)]
    struct Open {
        slot: u32,
        token: usize,
        /// Set once a mapping construction found the whole document plain: no later one stamps.
        plain_constructions: bool,
    }

    thread_local! {
        static OPEN: Cell<Option<Open>> = const { Cell::new(None) };
        static NEXT_SLOT: Cell<u32> = const { Cell::new(0) };
        static STAMPED: Cell<bool> = const { Cell::new(false) };
        static CONSTRUCTION_STAMPS: Cell<usize> = const { Cell::new(0) };
    }

    /// Closes the gate [`enter`] opened, restoring the one it replaced.
    #[must_use]
    pub struct Guard {
        previous: Option<Open>,
        previous_stamped: bool,
        previous_construction_stamps: usize,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            OPEN.with(|open| open.set(self.previous));
            STAMPED.with(|stamped| stamped.set(self.previous_stamped));
            CONSTRUCTION_STAMPS.with(|count| count.set(self.previous_construction_stamps));
        }
    }

    /// Open the gate for the document whose cursors carry `token`
    /// ([`DocumentCursor::document_token`](crate::jq::document::DocumentCursor::document_token)),
    /// under a slot no earlier evaluation used.
    pub fn enter(token: usize) -> Guard {
        let slot = NEXT_SLOT.with(|next| {
            let slot = next.get();
            next.set(slot.wrapping_add(1));
            slot
        });
        let previous = OPEN.with(|open| {
            open.replace(Some(Open {
                slot,
                token,
                plain_constructions: false,
            }))
        });
        let previous_stamped = STAMPED.with(|stamped| stamped.replace(false));
        let previous_construction_stamps = CONSTRUCTION_STAMPS.with(|count| count.replace(0));
        Guard {
            previous,
            previous_stamped,
            previous_construction_stamps,
        }
    }

    /// Counts one more mapping construction this gate was asked to stamp, and answers the count:
    /// a builder of many small mappings switches from reading each node's lines to asking the
    /// whole document once.
    #[inline]
    pub fn count_construction_stamp() -> usize {
        CONSTRUCTION_STAMPS.with(|count| {
            let next = count.get().saturating_add(1);
            count.set(next);
            next
        })
    }

    /// Whether a gate is open: the one check a builder makes before it stamps anything.
    #[inline]
    pub fn is_open() -> bool {
        OPEN.with(|open| open.get().is_some())
    }

    /// Whether a gate is open and no mapping construction under it has found its document plain:
    /// the one check a mapping construction makes before it stamps anything.
    #[inline]
    pub fn is_open_for_constructions() -> bool {
        OPEN.with(|open| open.get().is_some_and(|open| !open.plain_constructions))
    }

    /// Records that the open gate's document is plain, so that no later mapping construction
    /// under it stamps ([`is_open_for_constructions`]).
    pub fn mark_constructions_plain() {
        OPEN.with(|open| {
            if let Some(mut gate) = open.get() {
                gate.plain_constructions = true;
                open.set(Some(gate));
            }
        });
    }

    /// The handle of the node at `node_id` of the document with `token`, or `None` where the gate
    /// is closed or was opened for another document.
    #[inline]
    pub fn stamp(token: usize, node_id: usize) -> Option<SrcRef> {
        let open = OPEN.with(Cell::get)?;
        if open.token != token {
            return None;
        }
        let src = SrcRef::at(open.slot, node_id)?;
        STAMPED.with(|stamped| stamped.set(true));
        Some(src)
    }

    /// Whether this gate stamped any handle: a run that stamped none has nothing to resolve.
    #[inline]
    pub fn stamped() -> bool {
        STAMPED.with(Cell::get)
    }

    /// The node id `src` names in the document with `token`, when the open gate made it for that
    /// document.
    pub fn resolve(src: SrcRef, token: usize) -> Option<usize> {
        let open = OPEN.with(Cell::get)?;
        (open.slot == src.doc && open.token == token).then(|| src.bp_position())
    }
}

#[cfg(not(feature = "std"))]
mod imp {
    use super::SrcRef;

    /// Without `std` there is no `thread_local!` to hold a gate, so none is ever open and nothing
    /// is stamped: every value prints as it did before P2.
    #[must_use]
    pub struct Guard;

    pub fn enter(_token: usize) -> Guard {
        Guard
    }

    #[inline]
    pub fn is_open() -> bool {
        false
    }

    pub fn stamp(_token: usize, _node_id: usize) -> Option<SrcRef> {
        None
    }

    #[inline]
    pub fn stamped() -> bool {
        false
    }

    #[inline]
    pub fn count_construction_stamp() -> usize {
        0
    }

    #[inline]
    pub fn is_open_for_constructions() -> bool {
        false
    }

    pub fn mark_constructions_plain() {}

    pub fn resolve(_src: SrcRef, _token: usize) -> Option<usize> {
        None
    }
}

pub use imp::{
    count_construction_stamp, enter, is_open, is_open_for_constructions, mark_constructions_plain,
    resolve, stamp, stamped, Guard,
};

#[cfg(all(test, feature = "std"))]
mod tests {
    use super::*;

    /// [`may_hold_presentation_in`] by its definition: some byte of the window, with the one after
    /// it, is a mark, or ends a line holding an empty value.
    fn by_definition(text: &[u8], from: usize, to: usize) -> bool {
        let to = to.min(text.len());
        (from.min(to)..to).any(|at| {
            let after = text.get(at + 1).copied().unwrap_or(b'\n');
            is_mark(text[at], after)
                || (may_end_empty(text[at], after) && empty_value_line_ends_at(text, at + 1))
        })
    }

    #[test]
    fn the_block_scan_answers_what_the_definition_does_5429() {
        // Bytes the classes look at, and some they must not, over windows that start and end
        // anywhere relative to the 64-byte blocks.
        const ALPHABET: &[u8] = b"aaaaxxxx  ::--\n\n\r\t#'\"[]{}|>&*!~?%<NTFuralURA=09$;,.";
        let mut state = 0x9E37_79B9_7F4A_7C15_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let len = (next() % 300) as usize;
            // Mostly plain, so that a window often holds nothing.
            let rare = next() % 64;
            let text: Vec<u8> = (0..len)
                .map(|_| {
                    let r = next();
                    if r % 64 < rare {
                        ALPHABET[(r >> 8) as usize % ALPHABET.len()]
                    } else {
                        b"abc de\n"[(r >> 8) as usize % 7]
                    }
                })
                .collect();
            let from = (next() % (len as u64 + 1)) as usize;
            let to = from + (next() % (len as u64 + 1 - from as u64)) as usize;
            assert_eq!(
                may_hold_presentation_in(&text, from, to),
                by_definition(&text, from, to),
                "{:?} {from}..{to}",
                String::from_utf8_lossy(&text)
            );
        }
    }

    /// [`empty_value_line_ends_at`] as it read the next line before #5429's second slice: whole.
    fn empty_value_by_whole_lines(text: &[u8], end: usize) -> bool {
        let start = text[..end]
            .iter()
            .rposition(|&b| b == b'\n')
            .map_or(0, |at| at + 1);
        let line = &text[start..end];
        let line = &line[..line.len()
            - line
                .iter()
                .rev()
                .take_while(|&&b| matches!(b, b' ' | b'\t' | b'\r'))
                .count()];
        let mut col = line.iter().take_while(|&&b| b == b' ').count();
        let mut last_dash = None;
        while line.get(col) == Some(&b'-') && matches!(line.get(col + 1), None | Some(b' ')) {
            last_dash = Some(col);
            col += 1;
            col += line[col..].iter().take_while(|&&b| b == b' ').count();
        }
        let (column, key) = if col >= line.len() {
            match last_dash {
                Some(dash) => (dash, false),
                None => return false,
            }
        } else if line.ends_with(b":") {
            (col, true)
        } else {
            return false;
        };
        let mut at = end;
        let next = loop {
            match text[at..].iter().position(|&b| b == b'\n') {
                None => return true,
                Some(nl) => {
                    let from = at + nl + 1;
                    let to = text[from..]
                        .iter()
                        .position(|&b| b == b'\n')
                        .map_or(text.len(), |len| from + len);
                    let line = &text[from..to];
                    if line.iter().any(|&b| !matches!(b, b' ' | b'\t' | b'\r')) {
                        break line;
                    }
                    at = to;
                }
            }
        };
        let indent = next.iter().take_while(|&&b| b == b' ').count();
        let holds_value = indent > column
            || (key
                && indent == column
                && next.get(indent) == Some(&b'-')
                && matches!(next.get(indent + 1), None | Some(b' ' | b'\r')));
        !holds_value
    }

    #[test]
    fn the_next_line_is_read_as_far_as_it_needs_5429() {
        const ALPHABET: &[u8] = b"   \n\n\r\t-:-:ab#";
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = move || {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state
        };
        for _ in 0..20_000 {
            let len = (next() % 40) as usize;
            let text: Vec<u8> = (0..len)
                .map(|_| ALPHABET[(next() >> 8) as usize % ALPHABET.len()])
                .collect();
            for end in 0..=text.len() {
                assert_eq!(
                    empty_value_line_ends_at(&text, end),
                    empty_value_by_whole_lines(&text, end),
                    "{:?} at {end}",
                    String::from_utf8_lossy(&text)
                );
            }
        }
    }

    #[cfg(target_arch = "aarch64")]
    #[test]
    fn neon_classes_match_the_scalar_predicates_5429() {
        // Every byte, followed by every byte: the NEON lookups against `is_mark`/`may_end_empty`.
        let class = |lo: &[u8; 16], hi: &[u8; 16], b: u8| {
            lo[usize::from(b & 0xF)] & hi[usize::from(b >> 4)]
        };
        for b in 0..=255u8 {
            for n in 0..=255u8 {
                let c1 = class(&neon::LO_C1, &neon::HI_C1, b);
                let after = class(&neon::LO_N, &neon::HI_N, n);
                let mark = c1 & (after | 0x0F) != 0;
                let end = class(&neon::LO_E, &neon::HI_E, b) != 0 && after & 0x01 != 0;
                assert_eq!(mark, is_mark(b, n), "mark {b:#x} {n:#x}");
                assert_eq!(end, may_end_empty(b, n), "end {b:#x} {n:#x}");
            }
        }
    }

    #[test]
    fn a_text_may_hold_presentation_only_where_it_can_5429() {
        for plain in [
            &b"a: 1\nb:\n  - x\n  - null\n"[..],
            b"a:\n- x\n- y\n",
            b"- a: 1\n  b:\n    c: 2\n- d: x\n",
            b"-\n  a: 1\n",
            b"key: New value and true\n",
            b"",
        ] {
            assert!(!may_hold_presentation(plain), "{plain:?}");
        }
        for marked in [
            &b"a: 1 # c"[..],
            b"a: 'x'",
            b"a: \"x\"",
            b"a: [1]",
            b"a: {b: 1}",
            b"y: }",
            b"1]",
            b"a: |\n  x\n",
            b"a: >\n  x\n",
            b"a: &x 1",
            b"b: *x",
            b"a: !!str 1",
            b"a: ~",
            b"a: Null",
            b"a: NULL",
            b"a: True",
            b"a: TRUE",
            b"a: False",
            b"a: FALSE",
            b"? a\n: 1\n",
            b"<<:\n  a: 1\n",
            b"---\na: 1\n",
            // Empty values: at the end, before a sibling, an item at the key's column under a
            // dash, a lone dash, and a key followed by a shallower line.
            b"a:\n",
            b"a:   \r\nb: 1\n",
            b"- a:\n  b: 1\n",
            b"-\n- x\n",
            b"a:\n  b:\nc: 1\n",
            b"a: 1\nb:",
        ] {
            assert!(may_hold_presentation(marked), "{marked:?}");
        }
        // A mark anywhere in a long text, in a block or its remainder, and a `True` across the
        // boundary between two blocks.
        let plain = "key: New value\n".repeat(40);
        assert!(!may_hold_presentation(plain.as_bytes()));
        for at in [0, 63, 64, 65, plain.len() - 1] {
            let mut marked = plain.clone().into_bytes();
            marked[at] = b'#';
            assert!(may_hold_presentation(&marked), "# at {at}");
        }
        for at in 58..66 {
            let mut marked = plain.clone().into_bytes();
            marked[at..at + 4].copy_from_slice(b"True");
            assert!(may_hold_presentation(&marked), "True at {at}");
        }
    }

    #[test]
    fn a_stamp_resolves_only_under_its_own_gate_5429() {
        assert!(!is_open());
        assert_eq!(stamp(7, 3), None);
        let outer = enter(7);
        assert!(is_open());
        assert!(!stamped());
        // Another document's cursor is not stamped.
        assert_eq!(stamp(8, 3), None);
        let src = stamp(7, 3).expect("stamped");
        assert!(stamped());
        assert_eq!(src.bp_position(), 3);
        assert_eq!(resolve(src, 7), Some(3));
        assert_eq!(resolve(src, 8), None);
        {
            // A nested gate is another slot: the outer stamp does not resolve under it.
            let _inner = enter(7);
            assert!(!stamped());
            assert_eq!(resolve(src, 7), None);
        }
        assert!(stamped());
        assert_eq!(resolve(src, 7), Some(3));
        drop(outer);
        assert!(!is_open());
        assert_eq!(resolve(src, 7), None);
    }
}
