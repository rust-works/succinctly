#![allow(unsafe_code)] // runtime SIMD feature dispatch for escape scanning
//! Shared SIMD byte scanning.
//!
//! Finds the next byte in a buffer matching a predicate. The original consumer —
//! and the reason for the module's name — is "the next byte a text format would
//! need to *escape*", the hot inner loop of streaming-output transcoders.
//! Historically this lived in `yaml/simd/` while `jq/stream.rs` consumed it,
//! making jq depend on yaml internals (#125). It now lives here as a neutral,
//! shared utility that any consumer (jq streaming, jq/yq output escaping in #91,
//! jq format functions in #124) can use without a cross-module dependency.
//!
//! ## The predicate seam
//!
//! The scanning machinery — the 16/32-byte SIMD chunk loop, the movemask +
//! `trailing_zeros` position extraction, and the scalar remainder — is identical
//! across predicates; only the *set of bytes considered special* differs
//! (JSON escapes `"` / `\` / `< 0x20`; a future `@html` scanner would want
//! `<` / `>` / `&` / `'` / `"`, etc.). [`define_escape_scanner!`] captures the
//! machinery once and takes the predicate as a parameter: a scalar `|b| ...`
//! expression plus three per-backend mask helpers (NEON / AVX2 / SSE2). Adding a
//! new scanner (#124) is a new macro invocation, not another refactor of this
//! file. [`find_json_escape`] is its only instantiation.
//!
//! [`contains_cr`] (and [`contains_byte`], its kernels with the needle as a parameter) also live
//! here, but are hand-written rather than generated:
//! it answers "is there a match anywhere" rather than "where is the first one",
//! and skipping the per-chunk position extraction is worth several times the
//! throughput. See the comment above its kernels (#340).
//!
//! ## Dispatch
//!
//! Mirrors the previous `yaml/simd` dispatch exactly so output stays
//! byte-identical: NEON on aarch64 (16-byte), AVX2/SSE2 on x86_64 (32/16-byte),
//! scalar everywhere else and under `--features scalar-yaml`. AVX2 vs SSE2 is
//! chosen once per process via runtime detection; both compute the same answer,
//! so the choice never affects output.

// Intrinsic types used in the per-backend mask-helper signatures below.
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
use core::arch::aarch64::*;
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
use core::arch::x86_64::*;

/// Pack a NEON compare result (every lane `0x00` or `0xFF`) into a `u64` with
/// one *nibble* per byte lane: nibble `i` is `0xF` iff lane `i` matched, so
/// `mask != 0` is "any match" and `mask.trailing_zeros() / 4` is the first
/// matching lane. Shared across escape predicates (position extraction is
/// predicate-agnostic).
///
/// This is the `shrn` narrowing trick, not the multiply-based emulation the
/// crate's other `movemask`s use: `vshrn_n_u16::<4>` takes the top nibble of
/// each lane and its neighbour's bottom nibble in one instruction, so the
/// whole extraction is one vector op and one vector-to-GPR transfer. The
/// multiply form needed two lane extracts, two 64-bit multiplies and the
/// shifts/or to recombine them, and that latency sat on the critical path of
/// every 16-byte chunk -- the document splitter resolves each string with one
/// chunk (#2878), so on short-string documents it was paid once per string
/// and the scalar loop it replaced beat it in wall-clock time on an M4 Pro
/// (#2963). A nibble mask costs nothing the consumers care about: they only
/// test it for zero and take its trailing zeros.
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn neon_nibble_mask(v: uint8x16_t) -> u64 {
    // Each u16 lane is two adjacent bytes; shifting it right by 4 and
    // narrowing keeps byte 2k's high nibble in the low half and byte 2k+1's
    // low nibble in the high half of result byte k -- nibble i of the u64 is
    // therefore lane i of `v`.
    let nibbles = vshrn_n_u16::<4>(vreinterpretq_u16_u8(v));
    vget_lane_u64::<0>(vreinterpret_u64_u8(nibbles))
}

/// Whether the 32-byte AVX2 kernels should be dispatched.
///
/// Self-contained runtime detection (this module deliberately does not depend on
/// `yaml/simd`, so it does not honor the `SUCCINCTLY_SIMD` dispatch clamp; both
/// kernels compute the same answer, so escape output is identical either way).
/// Cached per process (STYLE-0003): dispatch is on the per-chunk hot path.
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline]
fn avx2_enabled() -> bool {
    static AVX2: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVX2.get_or_init(|| is_x86_feature_detected!("avx2"))
}

/// Generate a complete escape scanner (scalar + NEON + AVX2/SSE2 + dispatch) that
/// shares the chunked-scan machinery, parameterized by an escape predicate.
///
/// `scalar` is the byte-level predicate (used by the scalar fallback and every
/// SIMD kernel's remainder tail). `neon_mask` / `avx2_mask` / `sse2_mask` name
/// `#[target_feature]` helper fns that turn a loaded chunk into an all-ones/zeros
/// per-lane match vector for that predicate. The generated `find` reproduces the
/// exact per-arch dispatch of the pre-#125 `yaml/simd::find_json_escape`.
macro_rules! define_escape_scanner {
    (
        $(#[$meta:meta])*
        mod $modname:ident;
        scalar: |$b:ident| $pred:expr;
        neon_mask: $neon_mask:ident;
        avx2_mask: $avx2_mask:ident;
        sse2_mask: $sse2_mask:ident;
    ) => {
        $(#[$meta])*
        mod $modname {
            #[cfg(all(
                target_arch = "aarch64",
                not(feature = "broadword-yaml"),
                not(feature = "scalar-yaml")
            ))]
            use core::arch::aarch64::*;
            #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
            use core::arch::x86_64::*;

            /// Scalar reference and portable fallback. Returns the index of the
            /// first special byte at or after `start`, or `bytes.len()`.
            #[inline(always)]
            #[allow(dead_code)] // reference/fallback; SIMD path used when detected
            pub(crate) fn scalar(bytes: &[u8], start: usize) -> usize {
                for (i, &$b) in bytes[start..].iter().enumerate() {
                    if $pred {
                        return start + i;
                    }
                }
                bytes.len()
            }

            // ---- aarch64 NEON (16 bytes/iter) --------------------------------
            #[cfg(all(
                target_arch = "aarch64",
                not(feature = "broadword-yaml"),
                not(feature = "scalar-yaml")
            ))]
            #[inline(always)]
            pub(crate) fn neon(bytes: &[u8], start: usize) -> usize {
                if start >= bytes.len() {
                    return bytes.len();
                }
                // NEON wins from 16 bytes; scalar is faster for shorter tails.
                if bytes.len() - start >= 16 {
                    // SAFETY: NEON is mandatory on aarch64.
                    unsafe { neon_impl(bytes, start) }
                } else {
                    scalar(bytes, start)
                }
            }

            #[cfg(all(
                target_arch = "aarch64",
                not(feature = "broadword-yaml"),
                not(feature = "scalar-yaml")
            ))]
            #[target_feature(enable = "neon")]
            unsafe fn neon_impl(bytes: &[u8], start: usize) -> usize {
                let len = bytes.len();
                let data = &bytes[start..];
                let data_len = data.len();
                let mut offset = 0;
                while offset + 16 <= data_len {
                    let chunk = vld1q_u8(data.as_ptr().add(offset));
                    let matches = super::$neon_mask(chunk);
                    let mask = super::neon_nibble_mask(matches);
                    if mask != 0 {
                        // One nibble per lane: the first set nibble's index.
                        return start + offset + (mask.trailing_zeros() / 4) as usize;
                    }
                    offset += 16;
                }
                for (i, &$b) in data.iter().enumerate().skip(offset) {
                    if $pred {
                        return start + i;
                    }
                }
                len
            }

            // ---- x86_64 AVX2 (32) / SSE2 (16) --------------------------------
            /// x86 dispatch: AVX2 when detected, else the SSE2 baseline.
            #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
            #[inline(always)]
            pub(crate) fn x86(bytes: &[u8], start: usize) -> usize {
                if start >= bytes.len() {
                    return bytes.len();
                }
                let rem = bytes.len() - start;
                if rem < 16 {
                    return scalar(bytes, start);
                }
                #[cfg(any(test, feature = "std"))]
                {
                    if rem < 32 {
                        // SAFETY: SSE2 is the x86_64 baseline.
                        return unsafe { sse2(bytes, start) }
                            .map_or(bytes.len(), |off| start + off);
                    }
                    dispatch(bytes, start, super::avx2_enabled())
                }
                // No runtime detection without std: SSE2 is the x86_64 baseline.
                #[cfg(not(any(test, feature = "std")))]
                {
                    // SAFETY: SSE2 is the x86_64 baseline.
                    unsafe { sse2(bytes, start) }.map_or(bytes.len(), |off| start + off)
                }
            }

            /// Tier selection split out so both branches are deterministically
            /// testable: on an AVX2 runner the SSE2-baseline branch is otherwise
            /// never taken by dispatch.
            #[cfg(all(
                target_arch = "x86_64",
                not(feature = "scalar-yaml"),
                any(test, feature = "std")
            ))]
            #[inline(always)]
            pub(crate) fn dispatch(bytes: &[u8], start: usize, use_avx2: bool) -> usize {
                if use_avx2 {
                    // SAFETY: callers pass true only when AVX2 is detected.
                    unsafe { avx2(bytes, start) }.map_or(bytes.len(), |off| start + off)
                } else {
                    // SAFETY: SSE2 is the x86_64 baseline.
                    unsafe { sse2(bytes, start) }.map_or(bytes.len(), |off| start + off)
                }
            }

            /// AVX2 kernel: 32-byte main loop, 16-byte SSE2 tail, scalar remainder.
            /// Returns the offset from `start` to the first special byte, or `None`.
            #[cfg(all(
                target_arch = "x86_64",
                not(feature = "scalar-yaml"),
                any(test, feature = "std")
            ))]
            #[target_feature(enable = "avx2")]
            pub(crate) unsafe fn avx2(input: &[u8], start: usize) -> Option<usize> {
                let len = input.len();
                if start >= len {
                    return None;
                }
                let data = &input[start..];
                let data_len = data.len();
                let mut offset = 0;
                while offset + 32 <= data_len {
                    let chunk = _mm256_loadu_si256(data.as_ptr().add(offset).cast::<__m256i>());
                    let mask = _mm256_movemask_epi8(super::$avx2_mask(chunk)) as u32;
                    if mask != 0 {
                        return Some(offset + mask.trailing_zeros() as usize);
                    }
                    offset += 32;
                }
                if offset + 16 <= data_len {
                    let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());
                    let mask = _mm_movemask_epi8(super::$sse2_mask(chunk)) as u32;
                    if mask != 0 {
                        return Some(offset + mask.trailing_zeros() as usize);
                    }
                    offset += 16;
                }
                for (i, &$b) in data.iter().enumerate().skip(offset) {
                    if $pred {
                        return Some(i);
                    }
                }
                None
            }

            /// SSE2 kernel: 16-byte loop plus scalar remainder.
            #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
            #[target_feature(enable = "sse2")]
            pub(crate) unsafe fn sse2(input: &[u8], start: usize) -> Option<usize> {
                let len = input.len();
                if start >= len {
                    return None;
                }
                let data = &input[start..];
                let data_len = data.len();
                let mut offset = 0;
                while offset + 16 <= data_len {
                    let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());
                    let mask = _mm_movemask_epi8(super::$sse2_mask(chunk)) as u32;
                    if mask != 0 {
                        return Some(offset + mask.trailing_zeros() as usize);
                    }
                    offset += 16;
                }
                for (i, &$b) in data.iter().enumerate().skip(offset) {
                    if $pred {
                        return Some(i);
                    }
                }
                None
            }

            /// Public entry: index of the first special byte at/after `start`, or
            /// `bytes.len()`. Fast-exits when `start` is already past the end.
            #[inline(always)]
            pub(crate) fn find(bytes: &[u8], start: usize) -> usize {
                if start >= bytes.len() {
                    return bytes.len();
                }

                #[cfg(all(
                    target_arch = "aarch64",
                    not(feature = "broadword-yaml"),
                    not(feature = "scalar-yaml")
                ))]
                {
                    neon(bytes, start)
                }

                #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
                {
                    x86(bytes, start)
                }

                // Scalar everywhere else: under `scalar-yaml`, on non-x86/arm
                // targets, and on aarch64 under `broadword-yaml` (there is no
                // broadword escape kernel, so the SWAR build falls back to
                // scalar — the pre-#125 dispatch omitted this arm and failed to
                // compile in that configuration).
                #[cfg(any(
                    feature = "scalar-yaml",
                    all(target_arch = "aarch64", feature = "broadword-yaml"),
                    not(any(target_arch = "aarch64", target_arch = "x86_64"))
                ))]
                {
                    scalar(bytes, start)
                }
            }
        }
    };
}

// ---- JSON escape predicate -------------------------------------------------
//
// A byte needs JSON escaping iff it is `"`, `\`, or a control character
// (`< 0x20`, an UNSIGNED comparison). The unsigned test is load-bearing: a signed
// compare treats every byte >= 0x80 as negative and misreads UTF-8 continuation
// bytes as controls, returning an index mid-character and panicking callers that
// slice on it (#150/#230). x86 has no unsigned "less than", so we use saturating
// unsigned subtract: `subs_epu8(b, 0x1F) == 0` exactly when `b <= 0x1F`. Never
// reach for `cmpgt_epi8` here.

/// NEON match mask for the JSON escape predicate (`"`, `\`, `< 0x20`).
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn json_neon_mask(chunk: uint8x16_t) -> uint8x16_t {
    vorrq_u8(
        vorrq_u8(
            vceqq_u8(chunk, vdupq_n_u8(b'"')),
            vceqq_u8(chunk, vdupq_n_u8(b'\\')),
        ),
        vcltq_u8(chunk, vdupq_n_u8(0x20)), // unsigned byte < 0x20
    )
}

/// AVX2 match mask for the JSON escape predicate.
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn json_avx2_mask(chunk: __m256i) -> __m256i {
    _mm256_or_si256(
        _mm256_or_si256(
            _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(b'"' as i8)),
            _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(b'\\' as i8)),
        ),
        // byte < 0x20, unsigned — see the note above.
        _mm256_cmpeq_epi8(
            _mm256_subs_epu8(chunk, _mm256_set1_epi8(0x1F)),
            _mm256_setzero_si256(),
        ),
    )
}

/// SSE2 match mask for the JSON escape predicate.
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
#[inline]
#[target_feature(enable = "sse2")]
unsafe fn json_sse2_mask(chunk: __m128i) -> __m128i {
    _mm_or_si128(
        _mm_or_si128(
            _mm_cmpeq_epi8(chunk, _mm_set1_epi8(b'"' as i8)),
            _mm_cmpeq_epi8(chunk, _mm_set1_epi8(b'\\' as i8)),
        ),
        // byte < 0x20, unsigned — see the note above.
        _mm_cmpeq_epi8(
            _mm_subs_epu8(chunk, _mm_set1_epi8(0x1F)),
            _mm_setzero_si128(),
        ),
    )
}

define_escape_scanner! {
    /// JSON string escape scanner.
    mod json_escape;
    scalar: |b| b == b'"' || b == b'\\' || b < 0x20;
    neon_mask: json_neon_mask;
    avx2_mask: json_avx2_mask;
    sse2_mask: json_sse2_mask;
}

/// Find the next JSON-escapable byte in `bytes` at or after `start`.
///
/// Searches for `"`, `\`, or a control character (`< 0x20`) and returns the index
/// of the first match, or `bytes.len()` if none is found. This is the hot-path
/// scan for `write_json_string` in the YAML→JSON streaming transcoder and for
/// jq's streaming string output; it processes 16–32 bytes at a time with SIMD.
///
/// `#[inline(always)]` is load-bearing: without it the SIMD path regresses versus
/// scalar on short strings (O3 / #87).
#[inline(always)]
pub fn find_json_escape(bytes: &[u8], start: usize) -> usize {
    json_escape::find(bytes, start)
}

/// NEON match mask for jq's JSON escape predicate (`"`, `\`, `< 0x20`, or `0x7f` DEL).
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn json_jq_neon_mask(chunk: uint8x16_t) -> uint8x16_t {
    vorrq_u8(json_neon_mask(chunk), vceqq_u8(chunk, vdupq_n_u8(0x7F)))
}

/// AVX2 match mask for jq's JSON escape predicate (`"`, `\`, `< 0x20`, or `0x7f` DEL).
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn json_jq_avx2_mask(chunk: __m256i) -> __m256i {
    _mm256_or_si256(
        json_avx2_mask(chunk),
        _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(0x7F)),
    )
}

/// SSE2 match mask for jq's JSON escape predicate (`"`, `\`, `< 0x20`, or `0x7f` DEL).
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
#[inline]
#[target_feature(enable = "sse2")]
unsafe fn json_jq_sse2_mask(chunk: __m128i) -> __m128i {
    _mm_or_si128(
        json_sse2_mask(chunk),
        _mm_cmpeq_epi8(chunk, _mm_set1_epi8(0x7F)),
    )
}

define_escape_scanner! {
    /// jq JSON string escape scanner (`"`, `\`, `< 0x20`, or `0x7f` DEL).
    mod json_escape_jq;
    scalar: |b| b == b'"' || b == b'\\' || b < 0x20 || b == 0x7F;
    neon_mask: json_jq_neon_mask;
    avx2_mask: json_jq_avx2_mask;
    sse2_mask: json_jq_sse2_mask;
}

/// Find the next jq-escapable JSON byte in `bytes` at or after `start`.
///
/// Matches `"`, `\`, C0 controls (`< 0x20`), and DEL (`0x7f`) — the exact byte
/// set escaped by [`crate::jq::escape::write_json_body_jq`].
#[inline(always)]
pub fn find_json_escape_jq(bytes: &[u8], start: usize) -> usize {
    json_escape_jq::find(bytes, start)
}

// ---- Carriage-return existence scan -----------------------------------------
//
// The `has_cr` precheck the YAML oracle uses to pick its `HAS_CR`
// monomorphization (#340). Deliberately NOT a `define_escape_scanner!`
// instantiation, even though the predicate would fit in one line there.
//
// That machinery answers "where is the first match", and paying for the position
// is what made the first attempt at this too slow to ship. Its per-chunk cost is
// dominated by extracting a bitmask — on NEON that is the shift/multiply
// movemask emulation, roughly eleven operations per sixteen bytes. The precheck
// does not want a position; it wants one bit for the whole buffer. So it ORs the
// per-chunk compares together and reduces once, which lets it run four chunks
// per iteration and touch the reduction once per 64 (NEON/SSE2) or 128 (AVX2)
// bytes.
//
// The difference is not academic. `yaml_bench`'s `long_strings/4096b` is 410 KB
// that the parser bulk-skips at ~15 GB/s, so index build is ~28 µs; a
// position-finding precheck added ~12 µs to that — a 42% regression on the very
// benchmark the specialization was supposed to leave alone.
//
// The loop still early-exits, which costs nothing in the common case (a CR-free
// document is scanned to the end either way) and helps CRLF documents, which
// usually hit a `\r` in the first line.

/// NEON: 64 bytes per iteration, one horizontal reduce.
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[target_feature(enable = "neon")]
unsafe fn contains_byte_neon(bytes: &[u8], byte: u8) -> bool {
    let needle = vdupq_n_u8(byte);
    let p = bytes.as_ptr();
    let n = bytes.len();
    let mut i = 0;

    while i + 64 <= n {
        let m = vorrq_u8(
            vorrq_u8(
                vceqq_u8(vld1q_u8(p.add(i)), needle),
                vceqq_u8(vld1q_u8(p.add(i + 16)), needle),
            ),
            vorrq_u8(
                vceqq_u8(vld1q_u8(p.add(i + 32)), needle),
                vceqq_u8(vld1q_u8(p.add(i + 48)), needle),
            ),
        );
        if vmaxvq_u8(m) != 0 {
            return true;
        }
        i += 64;
    }
    while i + 16 <= n {
        if vmaxvq_u8(vceqq_u8(vld1q_u8(p.add(i)), needle)) != 0 {
            return true;
        }
        i += 16;
    }
    bytes[i..].contains(&byte)
}

/// AVX2: 128 bytes per iteration, one `vptest`.
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[target_feature(enable = "avx2")]
unsafe fn contains_byte_avx2(bytes: &[u8], byte: u8) -> bool {
    let needle = _mm256_set1_epi8(byte as i8);
    let p = bytes.as_ptr();
    let n = bytes.len();
    let mut i = 0;

    while i + 128 <= n {
        let load = |off: usize| _mm256_loadu_si256(p.add(i + off).cast::<__m256i>());
        let m = _mm256_or_si256(
            _mm256_or_si256(
                _mm256_cmpeq_epi8(load(0), needle),
                _mm256_cmpeq_epi8(load(32), needle),
            ),
            _mm256_or_si256(
                _mm256_cmpeq_epi8(load(64), needle),
                _mm256_cmpeq_epi8(load(96), needle),
            ),
        );
        // testz sets ZF when the AND is all-zero; m & m == m, so ZF == "no match".
        if _mm256_testz_si256(m, m) == 0 {
            return true;
        }
        i += 128;
    }
    while i + 32 <= n {
        let m = _mm256_cmpeq_epi8(_mm256_loadu_si256(p.add(i).cast::<__m256i>()), needle);
        if _mm256_testz_si256(m, m) == 0 {
            return true;
        }
        i += 32;
    }
    bytes[i..].contains(&byte)
}

/// SSE2 baseline: 64 bytes per iteration, one movemask.
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
#[target_feature(enable = "sse2")]
unsafe fn contains_byte_sse2(bytes: &[u8], byte: u8) -> bool {
    let needle = _mm_set1_epi8(byte as i8);
    let p = bytes.as_ptr();
    let n = bytes.len();
    let mut i = 0;

    while i + 64 <= n {
        let load = |off: usize| _mm_loadu_si128(p.add(i + off).cast::<__m128i>());
        let m = _mm_or_si128(
            _mm_or_si128(
                _mm_cmpeq_epi8(load(0), needle),
                _mm_cmpeq_epi8(load(16), needle),
            ),
            _mm_or_si128(
                _mm_cmpeq_epi8(load(32), needle),
                _mm_cmpeq_epi8(load(48), needle),
            ),
        );
        if _mm_movemask_epi8(m) != 0 {
            return true;
        }
        i += 64;
    }
    while i + 16 <= n {
        let m = _mm_cmpeq_epi8(_mm_loadu_si128(p.add(i).cast::<__m128i>()), needle);
        if _mm_movemask_epi8(m) != 0 {
            return true;
        }
        i += 16;
    }
    bytes[i..].contains(&byte)
}

/// Does `input` contain a carriage return anywhere?
///
/// The YAML oracle calls this once per document to choose between its two
/// `HAS_CR` monomorphizations (#340). A `false` answer means every `\r` arm in
/// the parser is provably dead for this input, so the LF-only specialization can
/// drop them and keep the pre-#324 codegen.
///
/// This runs on every `YamlIndex::build`, including the ones it cannot help, so
/// its cost is charged against documents that never see a `\r`. See the note
/// above the kernels for why it is hand-written rather than macro-generated.
#[inline]
#[allow(dead_code)] // used in Parser's debug_assert! and unit tests (#340, #8804)
pub fn contains_cr(input: &[u8]) -> bool {
    contains_byte(input, b'\r')
}

/// Does `input` contain `byte` anywhere? The kernels behind [`contains_cr`], with the needle as a
/// parameter: the YAML parser asks it for a tab too (#6214), so a document without one never pays
/// for the scan of its plain scalars that a tab after a Unicode line break needs.
#[inline]
pub fn contains_byte(input: &[u8], byte: u8) -> bool {
    #[cfg(all(
        target_arch = "aarch64",
        not(feature = "broadword-yaml"),
        not(feature = "scalar-yaml")
    ))]
    {
        // SAFETY: NEON is mandatory on aarch64.
        unsafe { contains_byte_neon(input, byte) }
    }

    #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
    {
        #[cfg(any(test, feature = "std"))]
        if avx2_enabled() {
            // SAFETY: guarded by runtime detection.
            return unsafe { contains_byte_avx2(input, byte) };
        }
        // SAFETY: SSE2 is the x86_64 baseline.
        unsafe { contains_byte_sse2(input, byte) }
    }

    // Scalar: under `scalar-yaml`, on aarch64 under `broadword-yaml` (no
    // broadword kernel here), and on every other target.
    #[cfg(any(
        feature = "scalar-yaml",
        all(target_arch = "aarch64", feature = "broadword-yaml"),
        not(any(target_arch = "aarch64", target_arch = "x86_64"))
    ))]
    {
        input.contains(&byte)
    }
}

// ---- Single-pass branch-free YAML pre-scans (#8804) -------------------------
//
// `build_semi_index_impl` needs whole-input facts up front in one pass instead
// of the previous two separate scans (`contains_cr` + `Parser::new`'s
// `contains_byte(b'\t')`):
//
// 1. `prescan_yaml_cr_tab(input) -> (has_cr, has_tab)` — used when
//    `!mode.yq_check_controls` (`YamlIndex::build`, `-p json`, `yq-locate`,
//    transcoded inputs). Runs 4 ALU ops/chunk (NEON 4x16B = 64B/iter,
//    AVX2 4x32B = 128B/iter, SSE2 4x16B = 64B/iter) with 2-way ILP.
//
// 2. `prescan_yaml_controls(input) -> YamlPrescan` — used when
//    `mode.yq_check_controls` (`succinctly yq` YAML mode). Answers `has_cr`,
//    `has_tab`, `has_disallowed_c0` (`< 0x20` other than `\t`, `\n`, `\r`),
//    and `may_have_fffe_ffff` (`0xEF` present — `U+FFFE` is `EF BF BE` and
//    `U+FFFF` is `EF BF BF`; absent from ASCII, Latin, Cyrillic, CJK Unified,
//    and emoji):
//    - NEON (4x16B = 64B/iter, 4 ALU ops/16B, 2-way ILP): `vqtbl2q_u8` over a
//      32-entry table for `0x00..=0x1F` (`\t`=1, `\n`=0, `\r`=2, other C0=4;
//      hardware zeroes all `>= 0x20`) plus `vceqq_u8(v, 0xEF)`.
//    - AVX2 (4x32B = 128B/iter, 7 ALU ops/32B, 2-way ILP, 10 YMM regs):
//      `adds_epu8(v, 0x70)` + `shuffle_epi8(lut_lo, s)` classifies `0x00..=0x0F`
//      (bit 7 is 1 for all `>= 0x10`, zeroing the shuffle), `min_epu8(v ^ 0x10)`
//      detects any byte in `0x10..=0x1F` (iff unsigned min `< 0x10`), plus
//      `cmpeq(v, 0xEF)`.
//    - SSE2 (2x16B = 32B/iter, 11 ALU ops/16B, 8 persistent XMM regs):
//      `v | allowed_ws` unsigned-min trick plus `cmpeq(v, 0xEF)`.

/// 32-byte classification table for C0 bytes (`0x00..=0x1F`) used by NEON `vqtbl2q_u8`:
/// - `0x09` (`\t`) -> `1`
/// - `0x0A` (`\n`) -> `0`
/// - `0x0D` (`\r`) -> `2`
/// - all other 29 bytes in `0x00..=0x1F` -> `4` (disallowed C0)
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
const C0_LUT_LO: [u8; 16] = [
    4, 4, 4, 4, 4, 4, 4, 4, // 0x00..=0x07
    4, 1, 0, 4, 4, 2, 4, 4, // 0x08..=0x0F (0x09=TAB, 0x0A=LF, 0x0D=CR)
];

#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
const C0_LUT_HI: [u8; 16] = [4; 16]; // 0x10..=0x1F: all disallowed C0

/// NEON match mask for disallowed C0 control bytes (`< 0x20`, excluding `\t`, `\n`, `\r`).
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn disallowed_c0_neon_mask(chunk: uint8x16_t) -> uint8x16_t {
    let lt20 = vcltq_u8(chunk, vdupq_n_u8(0x20));
    let allowed = vorrq_u8(
        vorrq_u8(
            vceqq_u8(chunk, vdupq_n_u8(b'\n')),
            vceqq_u8(chunk, vdupq_n_u8(b'\r')),
        ),
        vceqq_u8(chunk, vdupq_n_u8(b'\t')),
    );
    vbicq_u8(lt20, allowed)
}

/// AVX2 match mask for disallowed C0 control bytes (`< 0x20`, excluding `\t`, `\n`, `\r`).
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn disallowed_c0_avx2_mask(chunk: __m256i) -> __m256i {
    // Unsigned `byte <= 0x1F` via saturating unsigned subtraction (see `json_avx2_mask`).
    let lt20 = _mm256_cmpeq_epi8(
        _mm256_subs_epu8(chunk, _mm256_set1_epi8(0x1F)),
        _mm256_setzero_si256(),
    );
    let allowed = _mm256_or_si256(
        _mm256_or_si256(
            _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(b'\n' as i8)),
            _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(b'\r' as i8)),
        ),
        _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(b'\t' as i8)),
    );
    _mm256_andnot_si256(allowed, lt20)
}

/// SSE2 match mask for disallowed C0 control bytes (`< 0x20`, excluding `\t`, `\n`, `\r`).
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
#[inline]
#[target_feature(enable = "sse2")]
unsafe fn disallowed_c0_sse2_mask(chunk: __m128i) -> __m128i {
    let lt20 = _mm_cmpeq_epi8(
        _mm_subs_epu8(chunk, _mm_set1_epi8(0x1F)),
        _mm_setzero_si128(),
    );
    let allowed = _mm_or_si128(
        _mm_or_si128(
            _mm_cmpeq_epi8(chunk, _mm_set1_epi8(b'\n' as i8)),
            _mm_cmpeq_epi8(chunk, _mm_set1_epi8(b'\r' as i8)),
        ),
        _mm_cmpeq_epi8(chunk, _mm_set1_epi8(b'\t' as i8)),
    );
    _mm_andnot_si128(allowed, lt20)
}

define_escape_scanner! {
    /// Disallowed YAML C0 control-byte scanner (`< 0x20`, excluding `\t`, `\n`, `\r`).
    mod disallowed_c0;
    scalar: |b| b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r';
    neon_mask: disallowed_c0_neon_mask;
    avx2_mask: disallowed_c0_avx2_mask;
    sse2_mask: disallowed_c0_sse2_mask;
}

/// NEON match mask for UTF-8 lead byte `0xEF` (prefix of `U+FFFE`/`U+FFFF`).
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[inline]
#[target_feature(enable = "neon")]
unsafe fn byte_ef_neon_mask(chunk: uint8x16_t) -> uint8x16_t {
    vceqq_u8(chunk, vdupq_n_u8(0xEF))
}

/// AVX2 match mask for UTF-8 lead byte `0xEF` (prefix of `U+FFFE`/`U+FFFF`).
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline]
#[target_feature(enable = "avx2")]
unsafe fn byte_ef_avx2_mask(chunk: __m256i) -> __m256i {
    _mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(0xEFu8 as i8))
}

/// SSE2 match mask for UTF-8 lead byte `0xEF` (prefix of `U+FFFE`/`U+FFFF`).
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
#[inline]
#[target_feature(enable = "sse2")]
unsafe fn byte_ef_sse2_mask(chunk: __m128i) -> __m128i {
    _mm_cmpeq_epi8(chunk, _mm_set1_epi8(0xEFu8 as i8))
}

define_escape_scanner! {
    /// Fast SIMD `0xEF` lead-byte scanner for the cold `U+FFFE`/`U+FFFF` offset search.
    mod byte_ef;
    scalar: |b| b == 0xEF;
    neon_mask: byte_ef_neon_mask;
    avx2_mask: byte_ef_avx2_mask;
    sse2_mask: byte_ef_sse2_mask;
}

/// Find the first disallowed YAML C0 byte (`< 0x20`, excluding `\t`, `\n`, `\r`) at or after
/// `start`, or `input.len()` if none exists (#8804).
#[inline]
pub fn find_disallowed_c0(input: &[u8], start: usize) -> usize {
    disallowed_c0::find(input, start)
}

/// Byte offset of the first UTF-8 `U+FFFE` (`EF BF BE`) or `U+FFFF` (`EF BF BF`)
/// at or after `start`, stopping before `end`, using SIMD to skip non-`0xEF` spans (#8804).
pub fn find_nonchar_fffe_ffff(input: &[u8], start: usize, end: usize) -> Option<usize> {
    let bound = end.min(input.len());
    let limit = bound.checked_sub(2)?;
    let mut i = start;
    while i < limit {
        let at = byte_ef::find(&input[..limit], i);
        if at >= limit {
            return None;
        }
        if input[at + 1] == 0xBF && matches!(input[at + 2], 0xBE | 0xBF) {
            return Some(at);
        }
        i = at + 1;
    }
    None
}

/// Summary of the single-pass branch-free YAML control pre-scan (#8804, #8817).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct YamlPrescan {
    /// Whether the buffer contains any `\r` (`0x0D`).
    pub has_cr: bool,
    /// Whether the buffer contains any `\t` (`0x09`).
    pub has_tab: bool,
    /// Whether the buffer contains any non-ASCII byte (`>= 0x80`), used to skip the Unicode
    /// line-break check completely on ASCII inputs (#8817).
    pub has_non_ascii: bool,
    /// Whether the buffer contains any disallowed C0 byte (`< 0x20` other than `\t`, `\n`, `\r`).
    pub has_disallowed_c0: bool,
    /// Whether `0xEF` appears anywhere in the buffer (necessary condition for UTF-8 `U+FFFE`
    /// `EF BF BE` or `U+FFFF` `EF BF BF`; absent from ASCII, Latin, Cyrillic, CJK Unified, and
    /// emoji).
    pub may_have_fffe_ffff: bool,
}

/// Fold a scalar remainder into `state` and return `(has_cr, has_tab, has_non_ascii)`.
#[inline(always)]
fn prescan_yaml_cr_tab_tail(
    bytes: &[u8],
    mut has_cr: bool,
    mut has_tab: bool,
    mut has_non_ascii: bool,
) -> (bool, bool, bool) {
    for &b in bytes {
        has_cr |= b == b'\r';
        has_tab |= b == b'\t';
        has_non_ascii |= b >= 0x80;
    }
    (has_cr, has_tab, has_non_ascii)
}

/// Portable scalar `(has_cr, has_tab, has_non_ascii)` pre-scan.
#[inline]
fn prescan_yaml_cr_tab_scalar(bytes: &[u8]) -> (bool, bool, bool) {
    prescan_yaml_cr_tab_tail(bytes, false, false, false)
}

/// NEON: 64 bytes/iter (4x16B), 2-way ILP `(has_cr, has_tab, has_non_ascii)` pre-scan.
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[target_feature(enable = "neon")]
unsafe fn prescan_yaml_cr_tab_neon(bytes: &[u8]) -> (bool, bool, bool) {
    let n = bytes.len();
    if n < 16 {
        return prescan_yaml_cr_tab_scalar(bytes);
    }
    let p = bytes.as_ptr();
    let v_cr = vdupq_n_u8(b'\r');
    let v_tab = vdupq_n_u8(b'\t');
    let mut acc_cr0 = vdupq_n_u8(0);
    let mut acc_cr1 = vdupq_n_u8(0);
    let mut acc_tab0 = vdupq_n_u8(0);
    let mut acc_tab1 = vdupq_n_u8(0);
    let mut acc_hi0 = vdupq_n_u8(0);
    let mut acc_hi1 = vdupq_n_u8(0);

    let mut i = 0;
    while i + 64 <= n {
        let v0 = vld1q_u8(p.add(i));
        let v1 = vld1q_u8(p.add(i + 16));
        let v2 = vld1q_u8(p.add(i + 32));
        let v3 = vld1q_u8(p.add(i + 48));
        acc_cr0 = vorrq_u8(acc_cr0, vceqq_u8(v0, v_cr));
        acc_tab0 = vorrq_u8(acc_tab0, vceqq_u8(v0, v_tab));
        acc_hi0 = vorrq_u8(acc_hi0, v0);
        acc_cr1 = vorrq_u8(acc_cr1, vceqq_u8(v1, v_cr));
        acc_tab1 = vorrq_u8(acc_tab1, vceqq_u8(v1, v_tab));
        acc_hi1 = vorrq_u8(acc_hi1, v1);
        acc_cr0 = vorrq_u8(acc_cr0, vceqq_u8(v2, v_cr));
        acc_tab0 = vorrq_u8(acc_tab0, vceqq_u8(v2, v_tab));
        acc_hi0 = vorrq_u8(acc_hi0, v2);
        acc_cr1 = vorrq_u8(acc_cr1, vceqq_u8(v3, v_cr));
        acc_tab1 = vorrq_u8(acc_tab1, vceqq_u8(v3, v_tab));
        acc_hi1 = vorrq_u8(acc_hi1, v3);
        i += 64;
    }
    acc_cr0 = vorrq_u8(acc_cr0, acc_cr1);
    acc_tab0 = vorrq_u8(acc_tab0, acc_tab1);
    acc_hi0 = vorrq_u8(acc_hi0, acc_hi1);
    while i + 16 <= n {
        let v = vld1q_u8(p.add(i));
        acc_cr0 = vorrq_u8(acc_cr0, vceqq_u8(v, v_cr));
        acc_tab0 = vorrq_u8(acc_tab0, vceqq_u8(v, v_tab));
        acc_hi0 = vorrq_u8(acc_hi0, v);
        i += 16;
    }

    prescan_yaml_cr_tab_tail(
        &bytes[i..],
        vmaxvq_u8(acc_cr0) != 0,
        vmaxvq_u8(acc_tab0) != 0,
        vmaxvq_u8(acc_hi0) >= 0x80,
    )
}

/// AVX2: 128 bytes/iter (4x32B), 2-way ILP `(has_cr, has_tab, has_non_ascii)` pre-scan.
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[target_feature(enable = "avx2")]
unsafe fn prescan_yaml_cr_tab_avx2(bytes: &[u8]) -> (bool, bool, bool) {
    let n = bytes.len();
    if n < 32 {
        return prescan_yaml_cr_tab_sse2(bytes);
    }
    let p = bytes.as_ptr();
    let v_cr = _mm256_set1_epi8(b'\r' as i8);
    let v_tab = _mm256_set1_epi8(b'\t' as i8);
    let mut acc_cr0 = _mm256_setzero_si256();
    let mut acc_cr1 = _mm256_setzero_si256();
    let mut acc_tab0 = _mm256_setzero_si256();
    let mut acc_tab1 = _mm256_setzero_si256();
    let mut acc_hi0 = _mm256_setzero_si256();
    let mut acc_hi1 = _mm256_setzero_si256();

    let mut i = 0;
    while i + 128 <= n {
        let v0 = _mm256_loadu_si256(p.add(i).cast::<__m256i>());
        let v1 = _mm256_loadu_si256(p.add(i + 32).cast::<__m256i>());
        let v2 = _mm256_loadu_si256(p.add(i + 64).cast::<__m256i>());
        let v3 = _mm256_loadu_si256(p.add(i + 96).cast::<__m256i>());
        acc_cr0 = _mm256_or_si256(acc_cr0, _mm256_cmpeq_epi8(v0, v_cr));
        acc_tab0 = _mm256_or_si256(acc_tab0, _mm256_cmpeq_epi8(v0, v_tab));
        acc_hi0 = _mm256_or_si256(acc_hi0, v0);
        acc_cr1 = _mm256_or_si256(acc_cr1, _mm256_cmpeq_epi8(v1, v_cr));
        acc_tab1 = _mm256_or_si256(acc_tab1, _mm256_cmpeq_epi8(v1, v_tab));
        acc_hi1 = _mm256_or_si256(acc_hi1, v1);
        acc_cr0 = _mm256_or_si256(acc_cr0, _mm256_cmpeq_epi8(v2, v_cr));
        acc_tab0 = _mm256_or_si256(acc_tab0, _mm256_cmpeq_epi8(v2, v_tab));
        acc_hi0 = _mm256_or_si256(acc_hi0, v2);
        acc_cr1 = _mm256_or_si256(acc_cr1, _mm256_cmpeq_epi8(v3, v_cr));
        acc_tab1 = _mm256_or_si256(acc_tab1, _mm256_cmpeq_epi8(v3, v_tab));
        acc_hi1 = _mm256_or_si256(acc_hi1, v3);
        i += 128;
    }
    acc_cr0 = _mm256_or_si256(acc_cr0, acc_cr1);
    acc_tab0 = _mm256_or_si256(acc_tab0, acc_tab1);
    acc_hi0 = _mm256_or_si256(acc_hi0, acc_hi1);
    while i + 32 <= n {
        let v = _mm256_loadu_si256(p.add(i).cast::<__m256i>());
        acc_cr0 = _mm256_or_si256(acc_cr0, _mm256_cmpeq_epi8(v, v_cr));
        acc_tab0 = _mm256_or_si256(acc_tab0, _mm256_cmpeq_epi8(v, v_tab));
        acc_hi0 = _mm256_or_si256(acc_hi0, v);
        i += 32;
    }

    prescan_yaml_cr_tab_tail(
        &bytes[i..],
        _mm256_testz_si256(acc_cr0, acc_cr0) == 0,
        _mm256_testz_si256(acc_tab0, acc_tab0) == 0,
        _mm256_movemask_epi8(acc_hi0) != 0,
    )
}

/// SSE2: 64 bytes/iter (4x16B), 2-way ILP `(has_cr, has_tab, has_non_ascii)` pre-scan.
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
#[target_feature(enable = "sse2")]
unsafe fn prescan_yaml_cr_tab_sse2(bytes: &[u8]) -> (bool, bool, bool) {
    let n = bytes.len();
    if n < 16 {
        return prescan_yaml_cr_tab_scalar(bytes);
    }
    let p = bytes.as_ptr();
    let v_cr = _mm_set1_epi8(b'\r' as i8);
    let v_tab = _mm_set1_epi8(b'\t' as i8);
    let mut acc_cr0 = _mm_setzero_si128();
    let mut acc_cr1 = _mm_setzero_si128();
    let mut acc_tab0 = _mm_setzero_si128();
    let mut acc_tab1 = _mm_setzero_si128();
    let mut acc_hi0 = _mm_setzero_si128();
    let mut acc_hi1 = _mm_setzero_si128();

    let mut i = 0;
    while i + 64 <= n {
        let v0 = _mm_loadu_si128(p.add(i).cast::<__m128i>());
        let v1 = _mm_loadu_si128(p.add(i + 16).cast::<__m128i>());
        let v2 = _mm_loadu_si128(p.add(i + 32).cast::<__m128i>());
        let v3 = _mm_loadu_si128(p.add(i + 48).cast::<__m128i>());
        acc_cr0 = _mm_or_si128(acc_cr0, _mm_cmpeq_epi8(v0, v_cr));
        acc_tab0 = _mm_or_si128(acc_tab0, _mm_cmpeq_epi8(v0, v_tab));
        acc_hi0 = _mm_or_si128(acc_hi0, v0);
        acc_cr1 = _mm_or_si128(acc_cr1, _mm_cmpeq_epi8(v1, v_cr));
        acc_tab1 = _mm_or_si128(acc_tab1, _mm_cmpeq_epi8(v1, v_tab));
        acc_hi1 = _mm_or_si128(acc_hi1, v1);
        acc_cr0 = _mm_or_si128(acc_cr0, _mm_cmpeq_epi8(v2, v_cr));
        acc_tab0 = _mm_or_si128(acc_tab0, _mm_cmpeq_epi8(v2, v_tab));
        acc_hi0 = _mm_or_si128(acc_hi0, v2);
        acc_cr1 = _mm_or_si128(acc_cr1, _mm_cmpeq_epi8(v3, v_cr));
        acc_tab1 = _mm_or_si128(acc_tab1, _mm_cmpeq_epi8(v3, v_tab));
        acc_hi1 = _mm_or_si128(acc_hi1, v3);
        i += 64;
    }
    acc_cr0 = _mm_or_si128(acc_cr0, acc_cr1);
    acc_tab0 = _mm_or_si128(acc_tab0, acc_tab1);
    acc_hi0 = _mm_or_si128(acc_hi0, acc_hi1);
    while i + 16 <= n {
        let v = _mm_loadu_si128(p.add(i).cast::<__m128i>());
        acc_cr0 = _mm_or_si128(acc_cr0, _mm_cmpeq_epi8(v, v_cr));
        acc_tab0 = _mm_or_si128(acc_tab0, _mm_cmpeq_epi8(v, v_tab));
        acc_hi0 = _mm_or_si128(acc_hi0, v);
        i += 16;
    }

    prescan_yaml_cr_tab_tail(
        &bytes[i..],
        _mm_movemask_epi8(acc_cr0) != 0,
        _mm_movemask_epi8(acc_tab0) != 0,
        _mm_movemask_epi8(acc_hi0) != 0,
    )
}

/// Tier selection split out so both branches are deterministically testable on AVX2 CI runners.
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline(always)]
fn prescan_yaml_cr_tab_dispatch(input: &[u8], use_avx2: bool) -> (bool, bool, bool) {
    if use_avx2 {
        // SAFETY: callers pass true only when AVX2 is detected.
        unsafe { prescan_yaml_cr_tab_avx2(input) }
    } else {
        // SAFETY: SSE2 is the x86_64 baseline.
        unsafe { prescan_yaml_cr_tab_sse2(input) }
    }
}

/// Single-pass branch-free YAML `(has_cr, has_tab, has_non_ascii)` pre-scan for callers that do
/// not check disallowed control characters (`YamlIndex::build`, `-p json`, `yq-locate`, transcoded
/// inputs, #8804, #8817).
#[inline]
pub fn prescan_yaml_cr_tab(input: &[u8]) -> (bool, bool, bool) {
    #[cfg(all(
        target_arch = "aarch64",
        not(feature = "broadword-yaml"),
        not(feature = "scalar-yaml")
    ))]
    {
        // SAFETY: NEON is mandatory on aarch64.
        unsafe { prescan_yaml_cr_tab_neon(input) }
    }

    #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
    {
        #[cfg(any(test, feature = "std"))]
        {
            prescan_yaml_cr_tab_dispatch(input, avx2_enabled())
        }
        #[cfg(not(any(test, feature = "std")))]
        {
            // SAFETY: SSE2 is the x86_64 baseline.
            unsafe { prescan_yaml_cr_tab_sse2(input) }
        }
    }

    #[cfg(any(
        feature = "scalar-yaml",
        all(target_arch = "aarch64", feature = "broadword-yaml"),
        not(any(target_arch = "aarch64", target_arch = "x86_64"))
    ))]
    {
        prescan_yaml_cr_tab_scalar(input)
    }
}

/// Fold a scalar remainder into `s` and finalize [`YamlPrescan`].
#[inline(always)]
fn prescan_yaml_tail(bytes: &[u8], mut s: YamlPrescan) -> YamlPrescan {
    for &b in bytes {
        s.has_cr |= b == b'\r';
        s.has_tab |= b == b'\t';
        s.has_non_ascii |= b >= 0x80;
        s.has_disallowed_c0 |= b < 0x20 && b != b'\t' && b != b'\n' && b != b'\r';
        s.may_have_fffe_ffff |= b == 0xEF;
    }
    s
}

/// Portable scalar control pre-scan (also the reference for per-kernel tests).
#[inline]
fn prescan_yaml_scalar(bytes: &[u8]) -> YamlPrescan {
    prescan_yaml_tail(
        bytes,
        YamlPrescan {
            has_cr: false,
            has_tab: false,
            has_non_ascii: false,
            has_disallowed_c0: false,
            may_have_fffe_ffff: false,
        },
    )
}

/// Horizontal bitwise OR across the 16 byte lanes of an SSE2 vector.
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline]
#[target_feature(enable = "sse2")]
unsafe fn sse2_or_u8(v: __m128i) -> u8 {
    let v = _mm_or_si128(v, _mm_srli_si128::<8>(v));
    let v = _mm_or_si128(v, _mm_srli_si128::<4>(v));
    let v = _mm_or_si128(v, _mm_srli_si128::<2>(v));
    let v = _mm_or_si128(v, _mm_srli_si128::<1>(v));
    (_mm_cvtsi128_si32(v) & 0xFF) as u8
}

/// NEON: 64 bytes/iter (4x16B), 4 ALU ops/16B (`vqtbl2q_u8` + `vceqq_u8`), 2-way ILP.
#[cfg(all(
    target_arch = "aarch64",
    not(feature = "broadword-yaml"),
    not(feature = "scalar-yaml")
))]
#[target_feature(enable = "neon")]
unsafe fn prescan_yaml_neon(bytes: &[u8]) -> YamlPrescan {
    let n = bytes.len();
    if n < 16 {
        return prescan_yaml_scalar(bytes);
    }
    let p = bytes.as_ptr();
    let lut32 = uint8x16x2_t(vld1q_u8(C0_LUT_LO.as_ptr()), vld1q_u8(C0_LUT_HI.as_ptr()));
    let v_ef = vdupq_n_u8(0xEF);

    let mut acc_cls0 = vdupq_n_u8(0);
    let mut acc_cls1 = vdupq_n_u8(0);
    let mut acc_ef0 = vdupq_n_u8(0);
    let mut acc_ef1 = vdupq_n_u8(0);
    let mut acc_hi0 = vdupq_n_u8(0);
    let mut acc_hi1 = vdupq_n_u8(0);

    let mut i = 0;
    while i + 64 <= n {
        let v0 = vld1q_u8(p.add(i));
        let v1 = vld1q_u8(p.add(i + 16));
        let v2 = vld1q_u8(p.add(i + 32));
        let v3 = vld1q_u8(p.add(i + 48));
        acc_cls0 = vorrq_u8(acc_cls0, vqtbl2q_u8(lut32, v0));
        acc_ef0 = vorrq_u8(acc_ef0, vceqq_u8(v0, v_ef));
        acc_hi0 = vorrq_u8(acc_hi0, v0);
        acc_cls1 = vorrq_u8(acc_cls1, vqtbl2q_u8(lut32, v1));
        acc_ef1 = vorrq_u8(acc_ef1, vceqq_u8(v1, v_ef));
        acc_hi1 = vorrq_u8(acc_hi1, v1);
        acc_cls0 = vorrq_u8(acc_cls0, vqtbl2q_u8(lut32, v2));
        acc_ef0 = vorrq_u8(acc_ef0, vceqq_u8(v2, v_ef));
        acc_hi0 = vorrq_u8(acc_hi0, v2);
        acc_cls1 = vorrq_u8(acc_cls1, vqtbl2q_u8(lut32, v3));
        acc_ef1 = vorrq_u8(acc_ef1, vceqq_u8(v3, v_ef));
        acc_hi1 = vorrq_u8(acc_hi1, v3);
        i += 64;
    }
    acc_cls0 = vorrq_u8(acc_cls0, acc_cls1);
    acc_ef0 = vorrq_u8(acc_ef0, acc_ef1);
    acc_hi0 = vorrq_u8(acc_hi0, acc_hi1);
    while i + 16 <= n {
        let v = vld1q_u8(p.add(i));
        acc_cls0 = vorrq_u8(acc_cls0, vqtbl2q_u8(lut32, v));
        acc_ef0 = vorrq_u8(acc_ef0, vceqq_u8(v, v_ef));
        acc_hi0 = vorrq_u8(acc_hi0, v);
        i += 16;
    }

    // Horizontal bitwise OR across all 16 byte lanes of `acc_cls0`.
    let cls8 = vorr_u8(vget_low_u8(acc_cls0), vget_high_u8(acc_cls0));
    let cls_u64 = vget_lane_u64::<0>(vreinterpret_u64_u8(cls8));
    let cls_u32 = (cls_u64 | (cls_u64 >> 32)) as u32;
    let cls_u16 = (cls_u32 | (cls_u32 >> 16)) as u16;
    let cls = (cls_u16 | (cls_u16 >> 8)) as u8;

    prescan_yaml_tail(
        &bytes[i..],
        YamlPrescan {
            has_tab: (cls & 1) != 0,
            has_cr: (cls & 2) != 0,
            has_non_ascii: vmaxvq_u8(acc_hi0) >= 0x80,
            has_disallowed_c0: (cls & 4) != 0,
            may_have_fffe_ffff: vmaxvq_u8(acc_ef0) != 0,
        },
    )
}

/// AVX2: 128 bytes/iter (4x32B), 7 ALU ops/32B, 2-way ILP, 11 persistent YMM regs (zero spills).
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[target_feature(enable = "avx2")]
unsafe fn prescan_yaml_avx2(bytes: &[u8]) -> YamlPrescan {
    let n = bytes.len();
    if n < 32 {
        return prescan_yaml_sse2(bytes);
    }
    let p = bytes.as_ptr();
    let v_70 = _mm256_set1_epi8(0x70);
    // 16-byte C0 classification table (0x00..=0x0F) broadcast to both 128-bit lanes:
    // 0x09=TAB(1), 0x0A=LF(0), 0x0D=CR(2), all other 0x00..=0x0F=disallowed(4).
    let lut_lo = _mm256_setr_epi8(
        4, 4, 4, 4, 4, 4, 4, 4, 4, 1, 0, 4, 4, 2, 4, 4, //
        4, 4, 4, 4, 4, 4, 4, 4, 4, 1, 0, 4, 4, 2, 4, 4,
    );
    let v_10 = _mm256_set1_epi8(0x10);
    let v_ef = _mm256_set1_epi8(0xEFu8 as i8);

    let mut acc_cls0 = _mm256_setzero_si256();
    let mut acc_cls1 = _mm256_setzero_si256();
    let mut acc_hi10_0 = _mm256_set1_epi8(-1);
    let mut acc_hi10_1 = _mm256_set1_epi8(-1);
    let mut acc_ef0 = _mm256_setzero_si256();
    let mut acc_ef1 = _mm256_setzero_si256();
    let mut acc_hi = _mm256_setzero_si256();

    macro_rules! step {
        ($v:expr, $cls:ident, $hi10:ident, $ef:ident) => {{
            let v = $v;
            // `0x00..=0x0F` -> `0x70..=0x7F` (bit 7 = 0, low nibble preserved);
            // `>= 0x10` -> `>= 0x80` (bit 7 = 1, so `pshufb` outputs 0).
            let s = _mm256_adds_epu8(v, v_70);
            $cls = _mm256_or_si256($cls, _mm256_shuffle_epi8(lut_lo, s));
            // `0x10..=0x1F` maps to `0x00..=0x0F` (< 0x10 unsigned); all other bytes >= 0x10.
            $hi10 = _mm256_min_epu8($hi10, _mm256_xor_si256(v, v_10));
            $ef = _mm256_or_si256($ef, _mm256_cmpeq_epi8(v, v_ef));
            acc_hi = _mm256_or_si256(acc_hi, v);
        }};
    }

    let mut i = 0;
    while i + 128 <= n {
        step!(
            _mm256_loadu_si256(p.add(i).cast::<__m256i>()),
            acc_cls0,
            acc_hi10_0,
            acc_ef0
        );
        step!(
            _mm256_loadu_si256(p.add(i + 32).cast::<__m256i>()),
            acc_cls1,
            acc_hi10_1,
            acc_ef1
        );
        step!(
            _mm256_loadu_si256(p.add(i + 64).cast::<__m256i>()),
            acc_cls0,
            acc_hi10_0,
            acc_ef0
        );
        step!(
            _mm256_loadu_si256(p.add(i + 96).cast::<__m256i>()),
            acc_cls1,
            acc_hi10_1,
            acc_ef1
        );
        i += 128;
    }
    acc_cls0 = _mm256_or_si256(acc_cls0, acc_cls1);
    acc_hi10_0 = _mm256_min_epu8(acc_hi10_0, acc_hi10_1);
    acc_ef0 = _mm256_or_si256(acc_ef0, acc_ef1);
    while i + 32 <= n {
        step!(
            _mm256_loadu_si256(p.add(i).cast::<__m256i>()),
            acc_cls0,
            acc_hi10_0,
            acc_ef0
        );
        i += 32;
    }

    let cls128 = _mm_or_si128(
        _mm256_castsi256_si128(acc_cls0),
        _mm256_extracti128_si256::<1>(acc_cls0),
    );
    let cls = sse2_or_u8(cls128);
    let hi10_mask = _mm256_cmpeq_epi8(
        _mm256_subs_epu8(acc_hi10_0, _mm256_set1_epi8(0x0F)),
        _mm256_setzero_si256(),
    );
    let has_hi10 = _mm256_testz_si256(hi10_mask, hi10_mask) == 0;

    prescan_yaml_tail(
        &bytes[i..],
        YamlPrescan {
            has_tab: (cls & 1) != 0,
            has_cr: (cls & 2) != 0,
            has_non_ascii: _mm256_movemask_epi8(acc_hi) != 0,
            has_disallowed_c0: (cls & 4) != 0 || has_hi10,
            may_have_fffe_ffff: _mm256_testz_si256(acc_ef0, acc_ef0) == 0,
        },
    )
}

/// SSE2 baseline (`no_std` x86_64): 32 bytes/iter (2x16B), 11 ALU ops/16B, 9 persistent XMM regs.
#[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
#[target_feature(enable = "sse2")]
unsafe fn prescan_yaml_sse2(bytes: &[u8]) -> YamlPrescan {
    let n = bytes.len();
    if n < 16 {
        return prescan_yaml_scalar(bytes);
    }
    let p = bytes.as_ptr();
    let v_lf = _mm_set1_epi8(b'\n' as i8);
    let v_cr = _mm_set1_epi8(b'\r' as i8);
    let v_tab = _mm_set1_epi8(b'\t' as i8);
    let v_ef = _mm_set1_epi8(0xEFu8 as i8);

    let mut acc_cr = _mm_setzero_si128();
    let mut acc_tab = _mm_setzero_si128();
    let mut acc_min = _mm_set1_epi8(-1);
    let mut acc_ef = _mm_setzero_si128();
    let mut acc_hi = _mm_setzero_si128();

    macro_rules! step {
        ($v:expr) => {{
            let v = $v;
            let eq_cr = _mm_cmpeq_epi8(v, v_cr);
            acc_cr = _mm_or_si128(acc_cr, eq_cr);
            let t = _mm_or_si128(v, eq_cr);
            let eq_tab = _mm_cmpeq_epi8(v, v_tab);
            acc_tab = _mm_or_si128(acc_tab, eq_tab);
            let t = _mm_or_si128(t, eq_tab);
            let t = _mm_or_si128(t, _mm_cmpeq_epi8(v, v_lf));
            acc_min = _mm_min_epu8(acc_min, t);
            acc_ef = _mm_or_si128(acc_ef, _mm_cmpeq_epi8(v, v_ef));
            acc_hi = _mm_or_si128(acc_hi, v);
        }};
    }

    let mut i = 0;
    while i + 32 <= n {
        step!(_mm_loadu_si128(p.add(i).cast::<__m128i>()));
        step!(_mm_loadu_si128(p.add(i + 16).cast::<__m128i>()));
        i += 32;
    }
    if i + 16 <= n {
        step!(_mm_loadu_si128(p.add(i).cast::<__m128i>()));
        i += 16;
    }

    let bad_c0 = _mm_cmpeq_epi8(
        _mm_subs_epu8(acc_min, _mm_set1_epi8(0x1F)),
        _mm_setzero_si128(),
    );

    prescan_yaml_tail(
        &bytes[i..],
        YamlPrescan {
            has_cr: _mm_movemask_epi8(acc_cr) != 0,
            has_tab: _mm_movemask_epi8(acc_tab) != 0,
            has_non_ascii: _mm_movemask_epi8(acc_hi) != 0,
            has_disallowed_c0: _mm_movemask_epi8(bad_c0) != 0,
            may_have_fffe_ffff: _mm_movemask_epi8(acc_ef) != 0,
        },
    )
}

/// Tier selection split out so both branches are deterministically testable on AVX2 CI runners
/// (mirrors `define_escape_scanner!`'s `dispatch` helper).
#[cfg(all(
    target_arch = "x86_64",
    not(feature = "scalar-yaml"),
    any(test, feature = "std")
))]
#[inline(always)]
fn prescan_yaml_dispatch(input: &[u8], use_avx2: bool) -> YamlPrescan {
    if use_avx2 {
        // SAFETY: callers pass true only when AVX2 is detected.
        unsafe { prescan_yaml_avx2(input) }
    } else {
        // SAFETY: SSE2 is the x86_64 baseline.
        unsafe { prescan_yaml_sse2(input) }
    }
}

/// Single-pass branch-free YAML pre-scan for CR, TAB, disallowed C0, and potential
/// `U+FFFE`/`U+FFFF` (`0xEF` present) (#8804).
#[inline]
pub fn prescan_yaml_controls(input: &[u8]) -> YamlPrescan {
    #[cfg(all(
        target_arch = "aarch64",
        not(feature = "broadword-yaml"),
        not(feature = "scalar-yaml")
    ))]
    {
        // SAFETY: NEON is mandatory on aarch64.
        unsafe { prescan_yaml_neon(input) }
    }

    #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
    {
        #[cfg(any(test, feature = "std"))]
        {
            prescan_yaml_dispatch(input, avx2_enabled())
        }
        #[cfg(not(any(test, feature = "std")))]
        {
            // SAFETY: SSE2 is the x86_64 baseline.
            unsafe { prescan_yaml_sse2(input) }
        }
    }

    #[cfg(any(
        feature = "scalar-yaml",
        all(target_arch = "aarch64", feature = "broadword-yaml"),
        not(any(target_arch = "aarch64", target_arch = "x86_64"))
    ))]
    {
        prescan_yaml_scalar(input)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Independent scalar reference (kept separate from the module's own `scalar`
    /// so a bug in the shared machinery cannot mask itself).
    fn reference(bytes: &[u8], start: usize) -> usize {
        for (i, &b) in bytes[start..].iter().enumerate() {
            if b == b'"' || b == b'\\' || b < 0x20 {
                return start + i;
            }
        }
        bytes.len()
    }

    #[test]
    fn basic_quote() {
        assert_eq!(find_json_escape(b"hello\"world", 0), 5);
    }

    #[test]
    fn basic_backslash() {
        assert_eq!(find_json_escape(b"hello\\world", 0), 5);
    }

    #[test]
    fn basic_control() {
        assert_eq!(find_json_escape(b"hello\nworld", 0), 5);
        assert_eq!(find_json_escape(b"hello\tworld", 0), 5);
        assert_eq!(find_json_escape(b"hello\x00world", 0), 5);
    }

    #[test]
    fn none_found_returns_len() {
        let input = b"hello world";
        assert_eq!(find_json_escape(input, 0), input.len());
    }

    #[test]
    fn long_string_simd_path() {
        let mut input = vec![b'a'; 100];
        input[50] = b'"';
        assert_eq!(find_json_escape(&input, 0), 50);
    }

    #[test]
    fn empty_input() {
        assert_eq!(find_json_escape(b"", 0), 0);
    }

    #[test]
    fn start_past_end() {
        let input = b"hello";
        assert_eq!(find_json_escape(input, 10), input.len());
    }

    #[test]
    fn with_offset() {
        let input = b"abc\"def\"ghi";
        assert_eq!(find_json_escape(input, 0), 3);
        assert_eq!(find_json_escape(input, 4), 7);
    }

    #[test]
    fn escape_at_chunk_and_double_chunk_boundary() {
        // Straddle the 16-byte and 32-byte chunk edges.
        for &(size, pos) in &[(32usize, 16usize), (64, 32), (32, 15)] {
            let mut input = vec![b'a'; size];
            input[pos] = if pos == 15 { b'\t' } else { b'"' };
            assert_eq!(find_json_escape(&input, 0), pos);
        }
    }

    #[test]
    fn simd_matches_scalar_including_utf8() {
        let cases: &[&[u8]] = &[
            b"",
            b"\"",
            b"\\",
            b"\n",
            b"\t",
            b"\r",
            b"\x00",
            b"no special chars here",
            b"quote at end\"",
            b"\"quote at start",
            b"has\\backslash",
            b"has both \" and \\ chars",
            b"control\x01char",
            &[b'x'; 100],
            // Non-ASCII: `byte < 0x20` must be an UNSIGNED test; a signed one
            // flags every byte >= 0x80 (#150/#230).
            "love ♥ and peace ☮".as_bytes(),
            "aaaaaaaaaaaaaaaa♥".as_bytes(),
            "日本語のテキストはここにあります".as_bytes(),
            "emoji 😁 in a string long enough for a full chunk".as_bytes(),
        ];
        for &input in cases {
            for start in 0..=input.len() {
                assert_eq!(
                    reference(input, start),
                    find_json_escape(input, start),
                    "mismatch for {input:?} at start {start}"
                );
            }
        }
    }

    /// Every byte value at every alignment, against the scalar reference.
    ///
    /// The test that would have caught #230: the x86 path once used a *signed*
    /// compare for `byte < 0x20`, so bytes >= 0x80 read as negative and were
    /// reported as control characters. Sweeping the offset matters as much as the
    /// value — SIMD engages only on full 16/32-byte chunks, so a byte is checked
    /// by SIMD at some positions and by the scalar tail at others.
    #[test]
    fn exhaustive_bytes_match_scalar() {
        for byte in 0u8..=255 {
            for pos in 0..40usize {
                let mut input = vec![b'a'; 40];
                input[pos] = byte;
                assert_eq!(
                    reference(&input, 0),
                    find_json_escape(&input, 0),
                    "mismatch for byte {byte:#04x} at offset {pos}"
                );
            }
        }
    }

    /// The contract callers rely on: the returned index either is the end of
    /// input or points at a byte that genuinely needs escaping — never mid-UTF-8.
    #[test]
    fn never_points_at_a_safe_byte() {
        let inputs: &[&str] = &[
            "love ♥ and peace ☮",
            "aaaaaaaaaaaaaaaa♥bbbbbbbbbbbbbbbb",
            "日本語のテキストはここにあります、もっと長く",
            "emoji 😁 in a string long enough for a full chunk",
            "mixed ♥ with \"quotes\" and \\slashes\\ and \nnewlines",
        ];
        for s in inputs {
            let bytes = s.as_bytes();
            let mut i = 0;
            while i < bytes.len() {
                let pos = find_json_escape(bytes, i);
                assert!(pos >= i && pos <= bytes.len(), "out of range for {s:?}");
                if pos == bytes.len() {
                    break;
                }
                let b = bytes[pos];
                assert!(
                    b == b'"' || b == b'\\' || b < 0x20,
                    "index {pos} for {s:?} points at safe byte {b:#04x}"
                );
                i = pos + 1;
            }
        }
    }

    /// The module-level `scalar` fallback is only reached through the SIMD
    /// kernels' short-string path (arch-dependent) or a scalar-only build, so
    /// exercise it directly on every target for parity and coverage.
    #[test]
    fn scalar_fallback_matches_reference() {
        let cases: &[&[u8]] = &[
            b"",
            b"\"",
            b"\\",
            b"\n",
            b"plain text",
            b"quote\"in\\the\tmiddle",
            "caf\u{e9} \u{2665} unicode".as_bytes(),
            &[b'x'; 40],
        ];
        for &input in cases {
            for start in 0..=input.len() {
                assert_eq!(
                    reference(input, start),
                    super::json_escape::scalar(input, start),
                    "scalar mismatch for {input:?} at start {start}"
                );
            }
        }
    }

    // ------------------------------------------------------------------------
    // Per-kernel differential tests (#193): exercise each x86 kernel directly,
    // regardless of what the dispatcher would pick, so the SSE2 kernel is tested
    // on AVX2 hardware and both are checked against the scalar reference across
    // the byte range (the tests that would have caught #150/#230). Gated off under
    // `scalar-yaml`, which cfg-excludes the very kernels these tests call.
    // ------------------------------------------------------------------------
    #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
    mod x86_kernels {
        use super::reference;

        /// AVX2 detection guard; emits a visible `SKIPPED` line when unavailable
        /// so a fully-skipped kernel does not read as green (#193).
        fn has_avx2() -> bool {
            crate::util::simd::note_simd_skip_unless(is_x86_feature_detected!("avx2"), "avx2")
        }

        fn sse2_index(input: &[u8], start: usize) -> usize {
            // SAFETY: SSE2 is the x86_64 baseline.
            unsafe { super::super::json_escape::sse2(input, start) }
                .map_or(input.len(), |off| start + off)
        }

        fn avx2_index(input: &[u8], start: usize) -> usize {
            // SAFETY: gated on runtime AVX2 detection by callers.
            unsafe { super::super::json_escape::avx2(input, start) }
                .map_or(input.len(), |off| start + off)
        }

        /// Multibyte UTF-8 cases sized to hit the SSE2 16-byte loop, the AVX2
        /// 32-byte loop, its 16-byte tail, and the scalar tails.
        fn non_ascii_cases() -> Vec<&'static [u8]> {
            vec![
                "café au lait, s'il vous plaît".as_bytes(),
                "love ♥ and peace ☮".as_bytes(), // original #230 repro
                "日本語のテキストはここにあります".as_bytes(),
                "emoji 😁 in a string long enough for a full chunk".as_bytes(),
                "aaaaaaaaaaaaaaaa♥".as_bytes(), // multibyte at the 16-byte boundary
                "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa😁".as_bytes(), // at the 32-byte boundary
                "mixed \"quote\" and café and \\ backslash".as_bytes(),
                "日本語 with a \n control in the middle of CJK 文字".as_bytes(),
            ]
        }

        #[test]
        fn kernels_match_scalar_non_ascii() {
            let run_avx2 = has_avx2();
            for input in non_ascii_cases() {
                for start in [0usize, 1, 3] {
                    assert_eq!(
                        reference(input, start),
                        sse2_index(input, start),
                        "SSE2 mismatch for {input:?} at start {start}"
                    );
                    if run_avx2 {
                        assert_eq!(
                            reference(input, start),
                            avx2_index(input, start),
                            "AVX2 mismatch for {input:?} at start {start}"
                        );
                    }
                }
            }
        }

        #[test]
        fn sse2_exhaustive_bytes_match_scalar() {
            // Two 16-byte SSE2 chunks plus the scalar tail; bytes >= 0x80 are the
            // ones the signed compare misclassified (#150/#230).
            for byte in 0u8..=255 {
                for pos in 0..40 {
                    let mut input = [b'a'; 40];
                    input[pos] = byte;
                    assert_eq!(
                        reference(&input, 0),
                        sse2_index(&input, 0),
                        "SSE2 mismatch for byte 0x{byte:02x} at {pos}"
                    );
                }
            }
        }

        #[test]
        fn avx2_exhaustive_bytes_match_scalar() {
            // 56-byte buffer: one 32-byte AVX2 chunk, one 16-byte SSE2 tail, and
            // an 8-byte scalar tail — every internal path of the kernel. Skipped
            // (visibly, via has_avx2) on hardware without AVX2.
            if has_avx2() {
                for byte in 0u8..=255 {
                    for pos in 0..56 {
                        let mut input = [b'a'; 56];
                        input[pos] = byte;
                        assert_eq!(
                            reference(&input, 0),
                            avx2_index(&input, 0),
                            "AVX2 mismatch for byte 0x{byte:02x} at {pos}"
                        );
                    }
                }
            }
        }

        #[test]
        fn kernels_return_early_when_start_at_or_past_end() {
            // The `start >= len` guard in each kernel is never reached through
            // find() (which guards start earlier); exercise it directly.
            assert_eq!(sse2_index(b"", 0), 0);
            assert_eq!(sse2_index(b"abc", 3), 3);
            assert_eq!(sse2_index(b"abc", 9), 3);
            if has_avx2() {
                assert_eq!(avx2_index(b"", 0), 0);
                assert_eq!(avx2_index(b"abc", 3), 3);
                assert_eq!(avx2_index(b"abc", 9), 3);
            }
        }

        #[test]
        fn dispatch_selects_both_tiers() {
            // Cover both dispatch branches: the SSE2 baseline (always reachable)
            // and the AVX2 tier (when detected). find() only ever picks AVX2 on
            // this runner, so the SSE2-baseline branch needs an explicit call.
            let input = b"a long enough plain string \"with\" some \\ escapes inside";
            let want = reference(input, 0);
            assert_eq!(super::super::json_escape::dispatch(input, 0, false), want);
            if has_avx2() {
                assert_eq!(super::super::json_escape::dispatch(input, 0, true), want);
            }
        }
    }

    // ------------------------------------------------------------------------
    // NEON kernel exhaustive check (#186): every byte at positions covering the
    // 16-byte NEON path, the chunk boundary, and the <16-byte scalar remainder.
    // ------------------------------------------------------------------------
    #[cfg(all(
        target_arch = "aarch64",
        not(feature = "broadword-yaml"),
        not(feature = "scalar-yaml")
    ))]
    mod neon_kernel {
        use super::reference;

        #[test]
        fn exhaustive_bytes_match_scalar() {
            for b in 0u8..=255 {
                for &pos in &[0usize, 1, 7, 15, 16, 17, 31, 32, 33, 47] {
                    let mut input = vec![b'A'; 48];
                    input[pos] = b;
                    for &start in &[0usize, 3, 16] {
                        assert_eq!(
                            reference(&input, start),
                            super::super::json_escape::neon(&input, start),
                            "NEON mismatch for byte 0x{b:02x} at pos {pos}, start {start}"
                        );
                    }
                }
            }
        }

        #[test]
        fn neon_returns_len_when_start_past_end() {
            // The kernel's own `start >= len` guard, not reached through find().
            assert_eq!(super::super::json_escape::neon(b"abc", 9), 3);
        }

        /// The `shrn` nibble mask (#2963) maps lane `i` to nibble `i` and
        /// nothing else: pinned directly, lane by lane, so a lane-order slip
        /// (the narrowing interleaves neighbouring bytes) cannot hide behind
        /// the single-match sweep above, and with two matches per chunk so
        /// `trailing_zeros / 4` is checked to pick the *first* one.
        #[test]
        fn neon_nibble_mask_maps_each_lane_to_its_nibble_2963() {
            use core::arch::aarch64::vld1q_u8;
            for i in 0..16 {
                let mut lanes = [0u8; 16];
                lanes[i] = 0xFF;
                // SAFETY: NEON is mandatory on aarch64; `lanes` is 16 bytes.
                let mask = unsafe { super::super::neon_nibble_mask(vld1q_u8(lanes.as_ptr())) };
                assert_eq!(mask, 0xFu64 << (4 * i), "lane {i}");
                assert_eq!(mask.trailing_zeros() / 4, i as u32, "lane {i}");
                for j in (i + 1)..16 {
                    lanes[j] = 0xFF;
                    // SAFETY: as above.
                    let mask = unsafe { super::super::neon_nibble_mask(vld1q_u8(lanes.as_ptr())) };
                    assert_eq!(mask.trailing_zeros() / 4, i as u32, "lanes {i}+{j}");
                    lanes[j] = 0;
                }
            }
            // SAFETY: as above.
            assert_eq!(
                unsafe { super::super::neon_nibble_mask(vld1q_u8([0u8; 16].as_ptr())) },
                0
            );
            assert_eq!(
                // SAFETY: as above.
                unsafe { super::super::neon_nibble_mask(vld1q_u8([0xFFu8; 16].as_ptr())) },
                u64::MAX
            );
        }
    }

    // ------------------------------------------------------------------------
    // The `has_cr` precheck (#340).
    //
    // Both directions of a wrong answer matter, and only one of them is loud.
    // Under-reporting (`false` when a `\r` is present) sends a CRLF document down
    // the LF-only parser and silently corrupts it — `tests/yaml_crlf_tests.rs` and
    // the CRLF/CR reruns in `tests/yq_golden_tests.rs` catch that. Over-reporting
    // (`true` for a CR-free document) is *correct* and merely gives up the whole
    // optimization, so nothing else in the suite would notice; that is what these
    // exact-agreement tests are for.
    // ------------------------------------------------------------------------
    mod cr_precheck {
        use super::super::contains_cr;

        /// Independent reference, deliberately not `cr_scan::scalar`.
        fn reference(bytes: &[u8]) -> bool {
            bytes.contains(&b'\r')
        }

        #[test]
        fn agrees_with_reference_on_shapes() {
            let cases: Vec<Vec<u8>> = vec![
                b"".to_vec(),
                b"\r".to_vec(),
                b"\n".to_vec(),
                b"a: 1\n".to_vec(),
                b"a: 1\r\n".to_vec(),
                b"a: 1\rb: 2".to_vec(),
                b"no breaks at all".to_vec(),
                vec![b'a'; 1000],
                // 0x0A and 0x0D differ in one bit; a mask built for the wrong
                // constant would still "find line breaks" and read as working.
                b"lots\nof\nline\nfeeds\nbut\nno\ncarriage\nreturns\n".to_vec(),
            ];
            for input in &cases {
                assert_eq!(
                    reference(input),
                    contains_cr(input),
                    "mismatch for {input:?}"
                );
            }
        }

        /// A `\r` anywhere must be seen, whichever kernel path covers that offset.
        ///
        /// The lengths straddle every boundary in the three kernels: the 64-byte
        /// NEON/SSE2 main loop, the 128-byte AVX2 one, their 16- and 32-byte
        /// secondary loops, and the scalar remainder past both. A `\r` living only
        /// in a tail the main loop does not reach is exactly the miss that would
        /// send a CRLF document down the LF-only parser.
        #[test]
        fn finds_a_cr_at_every_offset_and_length() {
            for len in [
                0usize, 1, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 65, 95, 96, 127, 128, 129, 191,
                256, 257,
            ] {
                let clean = vec![b'a'; len];
                assert!(!contains_cr(&clean), "false positive at len {len}");
                for pos in 0..len {
                    let mut input = clean.clone();
                    input[pos] = b'\r';
                    assert!(contains_cr(&input), "missed CR at {pos} of {len}");
                }
            }
        }

        /// No other byte may be mistaken for `\r` — in particular not `\n`.
        #[test]
        fn no_other_byte_reports_as_cr() {
            for byte in 0u8..=255 {
                for pos in [0usize, 15, 16, 31, 32, 40] {
                    let mut input = vec![b'a'; 48];
                    input[pos] = byte;
                    assert_eq!(
                        byte == b'\r',
                        contains_cr(&input),
                        "byte {byte:#04x} at {pos}"
                    );
                }
            }
        }

        /// Every kernel directly, not just the one this CPU dispatches to.
        ///
        /// `contains_cr` picks a single backend per machine, so on an AVX2 runner
        /// the SSE2 kernel is never exercised by the tests above and on any x86
        /// box the NEON one is not compiled at all (#193). Sweep each available
        /// kernel over the same offsets the dispatcher test uses.
        #[test]
        fn every_available_kernel_agrees() {
            let lengths = [0usize, 15, 16, 31, 33, 63, 64, 65, 127, 128, 130];

            for len in lengths {
                let clean = vec![b'a'; len];
                let mut inputs = vec![(clean.clone(), false)];
                for pos in 0..len {
                    let mut dirty = clean.clone();
                    dirty[pos] = b'\r';
                    inputs.push((dirty, true));
                }

                for (input, want) in &inputs {
                    #[cfg(all(
                        target_arch = "aarch64",
                        not(feature = "broadword-yaml"),
                        not(feature = "scalar-yaml")
                    ))]
                    {
                        // SAFETY: NEON is mandatory on aarch64.
                        assert_eq!(
                            unsafe { super::super::contains_byte_neon(input, b'\r') },
                            *want,
                            "NEON, len {len}"
                        );
                    }
                    #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
                    {
                        // SAFETY: SSE2 is the x86_64 baseline.
                        assert_eq!(
                            unsafe { super::super::contains_byte_sse2(input, b'\r') },
                            *want,
                            "SSE2, len {len}"
                        );
                        if crate::util::simd::note_simd_skip_unless(
                            is_x86_feature_detected!("avx2"),
                            "avx2",
                        ) {
                            // SAFETY: guarded by runtime detection.
                            assert_eq!(
                                unsafe { super::super::contains_byte_avx2(input, b'\r') },
                                *want,
                                "AVX2, len {len}"
                            );
                        }
                    }
                    assert_eq!(input.contains(&b'\r'), *want, "scalar, len {len}");
                }
            }
        }

        /// #6214: the same kernels answer for any needle, a tab included, and the
        /// dispatcher agrees with the scalar search at every offset.
        #[test]
        fn contains_byte_finds_a_tab_at_every_offset_6214() {
            // 0xC2 and 0xE2 are the parser's other needles; 0xFF is the high-bit extreme.
            for needle in [b'\t', 0xC2, 0xE2, 0xFF] {
                for len in [
                    0usize, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65, 127, 128, 129, 200,
                ] {
                    let clean = vec![b'a'; len];
                    assert!(!super::super::contains_byte(&clean, needle), "len {len}");
                    for pos in 0..len {
                        let mut dirty = clean.clone();
                        dirty[pos] = needle;
                        assert!(
                            super::super::contains_byte(&dirty, needle),
                            "{needle:#x} at {pos} of {len}"
                        );
                        assert!(
                            !super::super::contains_byte(&dirty, b'\r'),
                            "{needle:#x} is no CR: {pos} of {len}"
                        );
                        #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
                        {
                            // SAFETY: SSE2 is the x86_64 baseline.
                            assert!(
                                unsafe { super::super::contains_byte_sse2(&dirty, needle) },
                                "SSE2 {needle:#x} at {pos} of {len}"
                            );
                        }
                        #[cfg(all(
                            target_arch = "aarch64",
                            not(feature = "broadword-yaml"),
                            not(feature = "scalar-yaml")
                        ))]
                        {
                            // SAFETY: NEON is mandatory on aarch64.
                            assert!(
                                unsafe { super::super::contains_byte_neon(&dirty, needle) },
                                "NEON {needle:#x} at {pos} of {len}"
                            );
                        }
                    }
                }
            }
        }

        /// #8804: `prescan_yaml_controls`, `prescan_yaml_cr_tab`, `find_disallowed_c0`, and
        /// `find_nonchar_fffe_ffff` agree with an independent bytewise reference across lengths
        /// 0..=300, every byte value `0x00..=0xFF`, chunk boundaries, CRLF/TAB/emoji/CJK/BOM
        /// shapes, and every available SIMD kernel directly.
        #[test]
        fn prescan_yaml_controls_matches_reference_8804() {
            use super::super::{
                find_disallowed_c0, find_nonchar_fffe_ffff, prescan_yaml_controls,
                prescan_yaml_cr_tab, prescan_yaml_cr_tab_scalar, prescan_yaml_scalar, YamlPrescan,
            };

            fn reference(input: &[u8]) -> YamlPrescan {
                YamlPrescan {
                    has_cr: input.contains(&b'\r'),
                    has_tab: input.contains(&b'\t'),
                    has_non_ascii: input.iter().any(|&b| b >= 0x80),
                    has_disallowed_c0: input
                        .iter()
                        .any(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r')),
                    may_have_fffe_ffff: input.contains(&0xEF),
                }
            }

            #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
            let has_avx2 =
                crate::util::simd::note_simd_skip_unless(is_x86_feature_detected!("avx2"), "avx2");

            let check_all_kernels = |input: &[u8], label: &str| {
                let want = reference(input);
                let want_cr_tab = (want.has_cr, want.has_tab, want.has_non_ascii);
                assert_eq!(prescan_yaml_controls(input), want, "dispatch: {label}");
                assert_eq!(prescan_yaml_scalar(input), want, "scalar: {label}");
                assert_eq!(
                    prescan_yaml_cr_tab(input),
                    want_cr_tab,
                    "cr_tab dispatch: {label}"
                );
                assert_eq!(
                    prescan_yaml_cr_tab_scalar(input),
                    want_cr_tab,
                    "cr_tab scalar: {label}"
                );
                #[cfg(all(
                    target_arch = "aarch64",
                    not(feature = "broadword-yaml"),
                    not(feature = "scalar-yaml")
                ))]
                {
                    // SAFETY: NEON is mandatory on aarch64.
                    assert_eq!(
                        unsafe { super::super::prescan_yaml_neon(input) },
                        want,
                        "NEON: {label}"
                    );
                    assert_eq!(
                        unsafe { super::super::prescan_yaml_cr_tab_neon(input) },
                        want_cr_tab,
                        "cr_tab NEON: {label}"
                    );
                }
                #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
                {
                    // SAFETY: SSE2 is the x86_64 baseline.
                    assert_eq!(
                        unsafe { super::super::prescan_yaml_sse2(input) },
                        want,
                        "SSE2: {label}"
                    );
                    assert_eq!(
                        unsafe { super::super::prescan_yaml_cr_tab_sse2(input) },
                        want_cr_tab,
                        "cr_tab SSE2: {label}"
                    );
                    if has_avx2 {
                        // SAFETY: guarded by runtime detection.
                        assert_eq!(
                            unsafe { super::super::prescan_yaml_avx2(input) },
                            want,
                            "AVX2: {label}"
                        );
                        assert_eq!(
                            unsafe { super::super::prescan_yaml_cr_tab_avx2(input) },
                            want_cr_tab,
                            "cr_tab AVX2: {label}"
                        );
                    }
                }
                let want_c0 = input
                    .iter()
                    .position(|&b| b < 0x20 && !matches!(b, b'\t' | b'\n' | b'\r'))
                    .unwrap_or(input.len());
                assert_eq!(find_disallowed_c0(input, 0), want_c0, "find_c0: {label}");
                let want_nonchar = input
                    .windows(3)
                    .position(|w| matches!(w, [0xEF, 0xBF, 0xBE | 0xBF]));
                assert_eq!(
                    find_nonchar_fffe_ffff(input, 0, input.len()),
                    want_nonchar,
                    "find_nonchar: {label}"
                );
            };

            // Lengths 0..=300: clean ASCII, all-LF, CRLF, tabbed ASCII.
            for len in 0..=300usize {
                check_all_kernels(&vec![b'a'; len], &format!("ascii len={len}"));
                check_all_kernels(&vec![b'\n'; len], &format!("lf len={len}"));
            }
            for len in [
                0usize, 1, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 65, 96, 127, 128, 129, 256, 300,
            ] {
                let mut crlf = vec![b'a'; len];
                for chunk in crlf.chunks_mut(10) {
                    if chunk.len() >= 2 {
                        chunk[0] = b'\r';
                        chunk[1] = b'\n';
                    }
                }
                check_all_kernels(&crlf, &format!("crlf len={len}"));
                let mut tabbed = vec![b'a'; len];
                if !tabbed.is_empty() {
                    tabbed[len / 2] = b'\t';
                }
                check_all_kernels(&tabbed, &format!("tabbed len={len}"));
            }

            // Every single byte 0x00..=0xFF at alignments covering 16B/32B/64B/128B chunks & tails
            // (including every byte in 0x10..=0x1F to pin AVX2's `xor 0x10 / min_epu8` path).
            for byte in 0u8..=255 {
                for pos in [
                    0usize, 1, 15, 16, 17, 31, 32, 33, 63, 64, 65, 95, 96, 127, 128, 139,
                ] {
                    let mut buf = vec![b'a'; 140];
                    buf[10] = b'\n';
                    buf[pos] = byte;
                    check_all_kernels(&buf, &format!("byte={byte:#04x} pos={pos}"));
                }
            }

            // Specific Unicode/byte cases:
            // - Latin, Cyrillic, CJK Unified, emoji -> no `0xEF`, so `may_have_fffe_ffff == false`
            // - CJK fullwidth (EF BC/BD), U+FEFF (EF BB BF), U+FFFD (EF BF BD) -> `0xEF` present
            //   so `may_have_fffe_ffff == true`, `find_nonchar_fffe_ffff == None`
            // - U+FFFE (EF BF BE) / U+FFFF (EF BF BF) across 16B/32B/64B/128B boundaries
            let bom_doc = "\u{FEFF}a: 1\nb: 2\n".repeat(10);
            let cjk_unified = "日本語のテキスト漢字中文テスト\n".repeat(10);
            let cjk_fullwidth = "ａｂｃ：１２３４５６７８９０\n".repeat(10);
            let emoji_doc = "a: 😀🎉🚀🔥💯\n".repeat(20);
            let fffd_doc = "a: \u{FFFD}\n".repeat(20);
            let only_bf = [b'a', 0xBF, b'b', b'\n'].repeat(40);
            let only_ef = [b'a', 0xEF, 0xBB, b'\n'].repeat(40);
            let named_cases: &[(&str, &[u8])] = &[
                ("bom", bom_doc.as_bytes()),
                ("cjk_unified", cjk_unified.as_bytes()),
                ("cjk_fullwidth", cjk_fullwidth.as_bytes()),
                ("emoji", emoji_doc.as_bytes()),
                ("fffd", fffd_doc.as_bytes()),
                ("only_bf", &only_bf),
                ("only_ef", &only_ef),
                ("crlf_clean", b"a: 1\r\nb: 2\r\n"),
                ("tab_clean", b"a:\t1\nb: 2\n"),
                ("crlf_tab_clean", b"a:\t1\r\nb: 2\r\n"),
                ("crlf_soh", b"a: 1\r\nb: \x01\r\n"),
                ("tab_us", b"a:\t1\nb: \x1f\n"),
                ("fffe_before_c0", "a: x\u{fffe}\x01y\n".as_bytes()),
                ("c0_before_fffe", "a: x\x01\u{fffe}y\n".as_bytes()),
                ("double_ef_fffe", b"a: x\xef\xef\xbf\xbey\n"),
                ("double_ef_ffff", b"a: x\xef\xef\xbf\xbfy\n"),
            ];
            for &(name, slice) in named_cases {
                check_all_kernels(slice, name);
            }
            assert!(!prescan_yaml_controls(cjk_unified.as_bytes()).may_have_fffe_ffff);
            assert!(!prescan_yaml_controls(emoji_doc.as_bytes()).may_have_fffe_ffff);
            assert!(!prescan_yaml_controls(&only_bf).may_have_fffe_ffff);
            for benign_ef in [
                bom_doc.as_bytes(),
                cjk_fullwidth.as_bytes(),
                fffd_doc.as_bytes(),
                only_ef.as_slice(),
            ] {
                assert!(prescan_yaml_controls(benign_ef).may_have_fffe_ffff);
                assert_eq!(find_nonchar_fffe_ffff(benign_ef, 0, benign_ef.len()), None);
            }

            // Split U+FFFE / U+FFFF across 16B, 32B, 64B, 128B boundaries.
            for boundary in [16usize, 32, 64, 128] {
                for seq in [&[0xEFu8, 0xBF, 0xBE][..], &[0xEF, 0xBF, 0xBF][..]] {
                    for delta in [0usize, 1, 2] {
                        let pos = boundary - delta;
                        let mut buf = vec![b'a'; boundary + 16];
                        buf[pos..pos + 3].copy_from_slice(seq);
                        check_all_kernels(
                            &buf,
                            &format!("split seq={seq:?} boundary={boundary} pos={pos}"),
                        );
                    }
                }
            }

            // `find_nonchar_fffe_ffff` respects `start` and `end` bounds.
            let two = "a: \u{fffe} b: \u{ffff}\n".as_bytes();
            assert_eq!(find_nonchar_fffe_ffff(two, 0, two.len()), Some(3));
            assert_eq!(find_nonchar_fffe_ffff(two, 0, 5), None); // `end` cuts off 3rd byte
            assert_eq!(find_nonchar_fffe_ffff(two, 0, 6), Some(3));
            assert_eq!(find_nonchar_fffe_ffff(two, 4, two.len()), Some(10));
            assert_eq!(find_nonchar_fffe_ffff(two, 11, two.len()), None);

            // Multi-class >=128B buffers placing `\t` (bit 0), `\r` (bit 1), a disallowed low C0
            // byte (`0x01`, bit 2), a `0x10..=0x1F` byte (`0x10`), and `0xEF` in distinct lanes
            // across both 2-way ILP accumulators (`acc_*0` and `acc_*1`), pinning horizontal OR
            // reduction on NEON (64B/iter) and AVX2 (128B/iter) directly.
            for &(tab_pos, cr_pos, lo_pos, hi_pos, ef_pos) in &[
                (1usize, 18, 35, 52, 69),
                (3, 36, 70, 104, 130),
                (17, 1, 51, 33, 129),
            ] {
                let mut buf = vec![b'a'; 160];
                buf[tab_pos] = b'\t';
                buf[cr_pos] = b'\r';
                buf[lo_pos] = 0x01;
                check_all_kernels(&buf, "multi_class_lo");
                buf[hi_pos] = 0x10;
                buf[ef_pos] = 0xEF;
                check_all_kernels(&buf, "multi_class_all");
                // Also without disallowed C0 (`\t` + `\r` in distinct lanes -> bit 0 | bit 1).
                let mut cr_tab_only = vec![b'a'; 160];
                cr_tab_only[tab_pos] = b'\t';
                cr_tab_only[cr_pos] = b'\r';
                check_all_kernels(&cr_tab_only, "multi_class_cr_tab");
            }

            // Direct scalar fallback checks for `disallowed_c0` and `byte_ef`.
            let c0_sample = b"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\x01bbbb\xef\xbf\xbecccc";
            assert_eq!(super::super::disallowed_c0::scalar(c0_sample, 0), 33);
            assert_eq!(super::super::byte_ef::scalar(c0_sample, 0), 38);

            // Cover both tiers of `prescan_yaml_dispatch`, `prescan_yaml_cr_tab_dispatch`,
            // `disallowed_c0::dispatch`, and `byte_ef::dispatch` on x86_64 (even on AVX2 CI).
            #[cfg(all(target_arch = "x86_64", not(feature = "scalar-yaml")))]
            {
                let sample = b"a: 1\r\nb:\t2\nc: aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\n";
                let want = reference(sample);
                let want_cr_tab = (want.has_cr, want.has_tab, want.has_non_ascii);
                assert_eq!(super::super::prescan_yaml_dispatch(sample, false), want);
                assert_eq!(
                    super::super::prescan_yaml_cr_tab_dispatch(sample, false),
                    want_cr_tab
                );
                assert_eq!(
                    super::super::disallowed_c0::dispatch(c0_sample, 0, false),
                    33
                );
                assert_eq!(super::super::byte_ef::dispatch(c0_sample, 0, false), 38);
                if has_avx2 {
                    assert_eq!(super::super::prescan_yaml_dispatch(sample, true), want);
                    assert_eq!(
                        super::super::prescan_yaml_cr_tab_dispatch(sample, true),
                        want_cr_tab
                    );
                    assert_eq!(
                        super::super::disallowed_c0::dispatch(c0_sample, 0, true),
                        33
                    );
                    assert_eq!(super::super::byte_ef::dispatch(c0_sample, 0, true), 38);
                }
            }
        }

        #[test]
        fn find_json_escape_jq_matches_scalar_across_lengths_and_del() {
            let reference = |bytes: &[u8], start: usize| -> usize {
                for (i, &b) in bytes.iter().enumerate().skip(start) {
                    if b == b'"' || b == b'\\' || b < 0x20 || b == 0x7F {
                        return i;
                    }
                }
                bytes.len()
            };
            for len in [0, 1, 7, 15, 16, 17, 31, 32, 33, 64, 97] {
                let plain = vec![b'a'; len];
                assert_eq!(
                    super::super::find_json_escape_jq(&plain, 0),
                    len,
                    "plain len={len}"
                );
                assert_eq!(
                    super::super::find_json_escape_jq(&plain, len + 5),
                    len,
                    "past-end len={len}"
                );
                for special in [b'"', b'\\', 0x00, 0x08, 0x0C, b'\n', 0x1F, 0x7F] {
                    for pos in [0, len / 2, len.saturating_sub(1)] {
                        if pos >= len {
                            continue;
                        }
                        let mut buf = vec![b'x'; len];
                        buf[pos] = special;
                        assert_eq!(
                            super::super::find_json_escape_jq(&buf, 0),
                            reference(&buf, 0),
                            "len={len} pos={pos} special=0x{special:02x}"
                        );
                    }
                }
            }
            // Non-ASCII bytes (>= 0x80) must never trigger jq's escape scan.
            let utf8 = "café naïve — emoji 🚀 repeated café naïve — emoji 🚀".as_bytes();
            assert_eq!(super::super::find_json_escape_jq(utf8, 0), utf8.len());
        }
    }
}
