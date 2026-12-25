#![allow(unsafe_code)] // x86_64 SSE2/AVX2 SIMD intrinsics
//! x86_64 SIMD-accelerated string scanning for YAML parsing.
//!
//! Uses SSE2 (baseline, 16 bytes) with optional AVX2 (32 bytes) when available.

#[cfg(target_arch = "x86_64")]
use core::arch::x86_64::*;

use super::scalar::{find_block_scalar_end_scalar, parse_anchor_name_scalar};
#[cfg(any(test, feature = "std"))]
use crate::util::simd::clamp_below_avx2;

// ============================================================================
// Dispatch clamp (SUCCINCTLY_SIMD)
// ============================================================================

/// Whether the 32-byte AVX2 kernels should be dispatched.
///
/// Combines runtime detection with the clamp-down-only `SUCCINCTLY_SIMD`
/// override: `SUCCINCTLY_SIMD=sse2` forces the 16-byte SSE2 kernels even on an
/// AVX2 CPU, which is how CI executes the SSE2 classify/skip-width path on
/// AVX2 runners (#247). Clamping can only lower the level, never raise it —
/// dispatching an undetected feature would be undefined behaviour.
///
/// Cached per STYLE-0003 (see `use_sve2`, `src/json/simd/mod.rs`): dispatch is
/// on the per-chunk hot path, so the env var is read once per process;
/// mutating it mid-run has no effect.
#[cfg(any(test, feature = "std"))]
#[inline]
fn avx2_enabled() -> bool {
    static AVX2: std::sync::OnceLock<bool> = std::sync::OnceLock::new();
    *AVX2.get_or_init(|| is_x86_feature_detected!("avx2") && !clamp_below_avx2())
}

// ============================================================================
// Multi-Character Classification (P0 Optimization)
// ============================================================================

/// Character classification results for a 32-byte chunk (AVX2).
/// Some fields are not currently used but are part of the classification infrastructure.
#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // STYLE-0005: SIMD classifier type; used only on some paths
pub struct YamlCharClass {
    /// Mask of bytes that are '\n'
    pub newlines: u32,
    /// Mask of bytes that are '\r'.
    ///
    /// YAML 1.2 §5.4 makes `\r` a line break in its own right, so scalar scans
    /// must stop at one exactly as they stop at `\n`. Kept separate from
    /// `newlines` so callers that genuinely mean LF still get LF (#324).
    ///
    /// Always `0` when the classifier was called with `HAS_CR == false`, which is
    /// how a document with no carriage return in it avoids paying for the compare
    /// (#340). Read it only under the same const the call site passed.
    pub carriage_returns: u32,
    /// Mask of bytes that are ':'
    pub colons: u32,
    /// Mask of bytes that are '-'
    pub hyphens: u32,
    /// Mask of bytes that are ' ' (space)
    pub spaces: u32,
    /// Mask of bytes that are '"'
    pub quotes_double: u32,
    /// Mask of bytes that are '\''
    pub quotes_single: u32,
    /// Mask of bytes that are '\\'
    pub backslashes: u32,
    /// Mask of bytes that are '#'
    pub hash: u32,
    /// Number of bytes actually classified: 32 (AVX2) or 16 (SSE2). Only the
    /// low `width` bits of each mask are meaningful. Callers must not assume
    /// 32 bytes were scanned — deriving the width from input length alone
    /// skipped structural bytes 16..31 on non-AVX2 CPUs (#193).
    pub width: usize,
}

impl YamlCharClass {
    /// Bytes at which a plain (unquoted) scalar scan must stop and re-examine.
    ///
    /// The scan may stop early and lose nothing but speed, so this only has to
    /// be a *superset* of what the parser's byte loop breaks on: `\n`, `\r`
    /// (YAML 1.2 §5.4 makes a lone CR a line break too — #324), `#`, and `:`.
    /// The loop re-checks the context-sensitive pair itself — `#` opens a
    /// comment only after whitespace, `:` ends a key only before whitespace —
    /// so the mask does not model that.
    ///
    /// Notably **not** `spaces`: a plain scalar may contain them (`key: hello
    /// world`), so stopping at each one only costs a re-entry into the byte
    /// loop.
    ///
    /// Kept verbatim in sync with `YamlCharClass16::plain_scalar_terminators`
    /// in `yaml::simd::broadword`, which is the same set for the ARM64 variant
    /// of `skip_unquoted_simd`. (Not an intra-doc link: that module is not
    /// compiled on x86_64.) The two disagreed until #185 — this one omitted
    /// `\r` before #324, and the broadword one added `spaces`.
    ///
    /// `HAS_CR` must be the one `classify_yaml_chars` was called with. Passing
    /// `false` drops the `\r` arm at compile time, which is sound precisely
    /// because that classifier left `carriage_returns` zero; the const is what
    /// lets the optimizer *know* it, across a `#[target_feature]` call it cannot
    /// see through (#340). The broadword twin takes no such parameter — the ARM
    /// classifier is ungated, and the path that reads it is disabled anyway.
    #[inline(always)]
    pub fn plain_scalar_terminators<const HAS_CR: bool>(&self) -> u32 {
        let mut terminators = self.newlines | self.colons | self.hash;
        if HAS_CR {
            terminators |= self.carriage_returns;
        }
        terminators
    }
}

/// Classify YAML structural characters in a 32-byte chunk using AVX2.
///
/// This is the main P0 optimization - bulk classification of YAML characters.
/// Falls back to SSE2 (16 bytes) for inputs smaller than 32 bytes.
///
/// `HAS_CR` selects whether the `\r` mask is computed at all. The kernels carry
/// `#[target_feature]`, so they are never inlined into their caller and the
/// optimizer cannot see that a caller ignores `carriage_returns` — the compare
/// and its movemask survive to the instruction stream unless the const removes
/// them here. That is the ~2pp the #324 attribution charges to this function
/// (#340).
#[inline]
pub fn classify_yaml_chars<const HAS_CR: bool>(
    input: &[u8],
    offset: usize,
) -> Option<YamlCharClass> {
    // Require at least 16 bytes for SSE2
    if offset + 16 > input.len() {
        return None;
    }

    #[cfg(any(test, feature = "std"))]
    {
        if offset + 32 <= input.len() && avx2_enabled() {
            return Some(unsafe { classify_yaml_chars_avx2::<HAS_CR>(input, offset) });
        }
    }

    // Fallback to SSE2 (requires 16 bytes minimum)
    if offset + 16 <= input.len() {
        return Some(unsafe { classify_yaml_chars_sse2::<HAS_CR>(input, offset) });
    }

    None
}

/// AVX2 implementation of character classification (32 bytes at a time).
#[cfg(any(test, feature = "std"))]
#[target_feature(enable = "avx2")]
unsafe fn classify_yaml_chars_avx2<const HAS_CR: bool>(
    input: &[u8],
    offset: usize,
) -> YamlCharClass {
    let chunk = _mm256_loadu_si256(input.as_ptr().add(offset).cast::<__m256i>());

    // Create comparison vectors for each character
    let v_newline = _mm256_set1_epi8(b'\n' as i8);
    let v_colon = _mm256_set1_epi8(b':' as i8);
    let v_hyphen = _mm256_set1_epi8(b'-' as i8);
    let v_space = _mm256_set1_epi8(b' ' as i8);
    let v_quote_double = _mm256_set1_epi8(b'"' as i8);
    let v_quote_single = _mm256_set1_epi8(b'\'' as i8);
    let v_backslash = _mm256_set1_epi8(b'\\' as i8);
    let v_hash = _mm256_set1_epi8(b'#' as i8);

    // Compare and extract masks
    let eq_newline = _mm256_cmpeq_epi8(chunk, v_newline);
    let eq_colon = _mm256_cmpeq_epi8(chunk, v_colon);
    let eq_hyphen = _mm256_cmpeq_epi8(chunk, v_hyphen);
    let eq_space = _mm256_cmpeq_epi8(chunk, v_space);
    let eq_quote_double = _mm256_cmpeq_epi8(chunk, v_quote_double);
    let eq_quote_single = _mm256_cmpeq_epi8(chunk, v_quote_single);
    let eq_backslash = _mm256_cmpeq_epi8(chunk, v_backslash);
    let eq_hash = _mm256_cmpeq_epi8(chunk, v_hash);

    YamlCharClass {
        newlines: _mm256_movemask_epi8(eq_newline) as u32,
        carriage_returns: if HAS_CR {
            _mm256_movemask_epi8(_mm256_cmpeq_epi8(chunk, _mm256_set1_epi8(b'\r' as i8))) as u32
        } else {
            0
        },
        colons: _mm256_movemask_epi8(eq_colon) as u32,
        hyphens: _mm256_movemask_epi8(eq_hyphen) as u32,
        spaces: _mm256_movemask_epi8(eq_space) as u32,
        quotes_double: _mm256_movemask_epi8(eq_quote_double) as u32,
        quotes_single: _mm256_movemask_epi8(eq_quote_single) as u32,
        backslashes: _mm256_movemask_epi8(eq_backslash) as u32,
        hash: _mm256_movemask_epi8(eq_hash) as u32,
        width: 32,
    }
}

/// SSE2 implementation of character classification (16 bytes at a time).
#[target_feature(enable = "sse2")]
unsafe fn classify_yaml_chars_sse2<const HAS_CR: bool>(
    input: &[u8],
    offset: usize,
) -> YamlCharClass {
    let chunk = _mm_loadu_si128(input.as_ptr().add(offset).cast::<__m128i>());

    // Create comparison vectors for each character
    let v_newline = _mm_set1_epi8(b'\n' as i8);
    let v_colon = _mm_set1_epi8(b':' as i8);
    let v_hyphen = _mm_set1_epi8(b'-' as i8);
    let v_space = _mm_set1_epi8(b' ' as i8);
    let v_quote_double = _mm_set1_epi8(b'"' as i8);
    let v_quote_single = _mm_set1_epi8(b'\'' as i8);
    let v_backslash = _mm_set1_epi8(b'\\' as i8);
    let v_hash = _mm_set1_epi8(b'#' as i8);

    // Compare and extract masks
    let eq_newline = _mm_cmpeq_epi8(chunk, v_newline);
    let eq_colon = _mm_cmpeq_epi8(chunk, v_colon);
    let eq_hyphen = _mm_cmpeq_epi8(chunk, v_hyphen);
    let eq_space = _mm_cmpeq_epi8(chunk, v_space);
    let eq_quote_double = _mm_cmpeq_epi8(chunk, v_quote_double);
    let eq_quote_single = _mm_cmpeq_epi8(chunk, v_quote_single);
    let eq_backslash = _mm_cmpeq_epi8(chunk, v_backslash);
    let eq_hash = _mm_cmpeq_epi8(chunk, v_hash);

    YamlCharClass {
        newlines: _mm_movemask_epi8(eq_newline) as u32,
        carriage_returns: if HAS_CR {
            _mm_movemask_epi8(_mm_cmpeq_epi8(chunk, _mm_set1_epi8(b'\r' as i8))) as u32
        } else {
            0
        },
        colons: _mm_movemask_epi8(eq_colon) as u32,
        hyphens: _mm_movemask_epi8(eq_hyphen) as u32,
        spaces: _mm_movemask_epi8(eq_space) as u32,
        quotes_double: _mm_movemask_epi8(eq_quote_double) as u32,
        quotes_single: _mm_movemask_epi8(eq_quote_single) as u32,
        backslashes: _mm_movemask_epi8(eq_backslash) as u32,
        hash: _mm_movemask_epi8(eq_hash) as u32,
        width: 16,
    }
}

/// Find the next newline using SIMD.
///
/// Returns offset from `start` to the newline, or `None` if not found.
#[inline]
pub fn find_newline_x86(input: &[u8], start: usize) -> Option<usize> {
    #[cfg(any(test, feature = "std"))]
    {
        if avx2_enabled() {
            return unsafe { find_newline_avx2(input, start) };
        }
    }

    unsafe { find_newline_sse2(input, start) }
}

#[target_feature(enable = "sse2")]
unsafe fn find_newline_sse2(input: &[u8], start: usize) -> Option<usize> {
    let data = &input[start..];
    let len = data.len();
    let mut offset = 0;

    let newline_vec = _mm_set1_epi8(b'\n' as i8);

    while offset + 16 <= len {
        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());
        let matches = _mm_cmpeq_epi8(chunk, newline_vec);
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }

        offset += 16;
    }

    // Handle remaining bytes
    (offset..len).find(|&i| data[i] == b'\n')
}

#[cfg(any(test, feature = "std"))]
#[target_feature(enable = "avx2")]
unsafe fn find_newline_avx2(input: &[u8], start: usize) -> Option<usize> {
    let data = &input[start..];
    let len = data.len();
    let mut offset = 0;

    let newline_vec = _mm256_set1_epi8(b'\n' as i8);

    while offset + 32 <= len {
        let chunk = _mm256_loadu_si256(data.as_ptr().add(offset).cast::<__m256i>());
        let matches = _mm256_cmpeq_epi8(chunk, newline_vec);
        let mask = _mm256_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }

        offset += 32;
    }

    // Handle remaining bytes with SSE2
    if offset + 16 <= len {
        let newline_vec_sse = _mm_set1_epi8(b'\n' as i8);
        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());
        let matches = _mm_cmpeq_epi8(chunk, newline_vec_sse);
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }
        offset += 16;
    }

    // Handle remaining bytes
    (offset..len).find(|&i| data[i] == b'\n')
}

// ============================================================================
// Original SIMD Functions (Enhanced)
// ============================================================================

/// Find the next double-quote or backslash using x86 SIMD.
///
/// Returns offset from `start` to the found character, or `None` if not found.
#[inline]
pub fn find_quote_or_escape_x86(input: &[u8], start: usize, end: usize) -> Option<usize> {
    // Runtime dispatch to best available implementation
    #[cfg(any(test, feature = "std"))]
    {
        if avx2_enabled() {
            // SAFETY: We just checked for AVX2 support
            return unsafe { find_quote_or_escape_avx2(input, start, end) };
        }
    }

    // SAFETY: SSE2 is guaranteed on x86_64
    unsafe { find_quote_or_escape_sse2(input, start, end) }
}

/// Find the next single-quote using x86 SIMD.
///
/// Returns offset from `start` to the found character, or `None` if not found.
#[inline]
pub fn find_single_quote_x86(input: &[u8], start: usize, end: usize) -> Option<usize> {
    // Runtime dispatch to best available implementation
    #[cfg(any(test, feature = "std"))]
    {
        if avx2_enabled() {
            // SAFETY: We just checked for AVX2 support
            return unsafe { find_single_quote_avx2(input, start, end) };
        }
    }

    // SAFETY: SSE2 is guaranteed on x86_64
    unsafe { find_single_quote_sse2(input, start, end) }
}

// ============================================================================
// SSE2 implementations (baseline, 16 bytes at a time)
// ============================================================================

#[target_feature(enable = "sse2")]
unsafe fn find_quote_or_escape_sse2(input: &[u8], start: usize, end: usize) -> Option<usize> {
    let len = end - start;
    let data = &input[start..end];
    let mut offset = 0;

    let quote_vec = _mm_set1_epi8(b'"' as i8);
    let backslash_vec = _mm_set1_epi8(b'\\' as i8);

    while offset + 16 <= len {
        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());

        // Compare against both targets
        let quotes = _mm_cmpeq_epi8(chunk, quote_vec);
        let backslashes = _mm_cmpeq_epi8(chunk, backslash_vec);

        // OR the results
        let matches = _mm_or_si128(quotes, backslashes);

        // Extract bitmask (one bit per byte)
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }

        offset += 16;
    }

    // Handle remaining bytes
    (offset..len).find(|&i| {
        let b = data[i];
        b == b'"' || b == b'\\'
    })
}

#[target_feature(enable = "sse2")]
unsafe fn find_single_quote_sse2(input: &[u8], start: usize, end: usize) -> Option<usize> {
    let len = end - start;
    let data = &input[start..end];
    let mut offset = 0;

    let quote_vec = _mm_set1_epi8(b'\'' as i8);

    while offset + 16 <= len {
        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());

        // Compare against single quote
        let matches = _mm_cmpeq_epi8(chunk, quote_vec);

        // Extract bitmask
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }

        offset += 16;
    }

    // Handle remaining bytes
    (offset..len).find(|&i| data[i] == b'\'')
}

// ============================================================================
// AVX2 implementations (32 bytes at a time)
// ============================================================================

#[cfg(any(test, feature = "std"))]
#[target_feature(enable = "avx2")]
unsafe fn find_quote_or_escape_avx2(input: &[u8], start: usize, end: usize) -> Option<usize> {
    let len = end - start;
    let data = &input[start..end];
    let mut offset = 0;

    let quote_vec = _mm256_set1_epi8(b'"' as i8);
    let backslash_vec = _mm256_set1_epi8(b'\\' as i8);

    while offset + 32 <= len {
        let chunk = _mm256_loadu_si256(data.as_ptr().add(offset).cast::<__m256i>());

        // Compare against both targets
        let quotes = _mm256_cmpeq_epi8(chunk, quote_vec);
        let backslashes = _mm256_cmpeq_epi8(chunk, backslash_vec);

        // OR the results
        let matches = _mm256_or_si256(quotes, backslashes);

        // Extract bitmask (one bit per byte)
        let mask = _mm256_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }

        offset += 32;
    }

    // Handle remaining bytes (16-31 bytes) with SSE2
    if offset + 16 <= len {
        let quote_vec_sse = _mm_set1_epi8(b'"' as i8);
        let backslash_vec_sse = _mm_set1_epi8(b'\\' as i8);

        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());
        let quotes = _mm_cmpeq_epi8(chunk, quote_vec_sse);
        let backslashes = _mm_cmpeq_epi8(chunk, backslash_vec_sse);
        let matches = _mm_or_si128(quotes, backslashes);
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }
        offset += 16;
    }

    // Handle remaining bytes (< 16)
    (offset..len).find(|&i| {
        let b = data[i];
        b == b'"' || b == b'\\'
    })
}

#[cfg(any(test, feature = "std"))]
#[target_feature(enable = "avx2")]
unsafe fn find_single_quote_avx2(input: &[u8], start: usize, end: usize) -> Option<usize> {
    let len = end - start;
    let data = &input[start..end];
    let mut offset = 0;

    let quote_vec = _mm256_set1_epi8(b'\'' as i8);

    while offset + 32 <= len {
        let chunk = _mm256_loadu_si256(data.as_ptr().add(offset).cast::<__m256i>());

        // Compare against single quote
        let matches = _mm256_cmpeq_epi8(chunk, quote_vec);

        // Extract bitmask
        let mask = _mm256_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }

        offset += 32;
    }

    // Handle remaining bytes (16-31 bytes) with SSE2
    if offset + 16 <= len {
        let quote_vec_sse = _mm_set1_epi8(b'\'' as i8);

        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());
        let matches = _mm_cmpeq_epi8(chunk, quote_vec_sse);
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0 {
            return Some(offset + mask.trailing_zeros() as usize);
        }
        offset += 16;
    }

    // Handle remaining bytes (< 16)
    (offset..len).find(|&i| data[i] == b'\'')
}

/// Count leading spaces (indentation) using x86 SIMD.
///
/// Returns the number of consecutive space characters starting at `start`.
#[inline]
pub fn count_leading_spaces_x86(input: &[u8], start: usize) -> usize {
    // Runtime dispatch to best available implementation
    #[cfg(any(test, feature = "std"))]
    {
        if avx2_enabled() {
            // SAFETY: We just checked for AVX2 support
            return unsafe { count_leading_spaces_avx2(input, start) };
        }
    }

    // SAFETY: SSE2 is guaranteed on x86_64
    unsafe { count_leading_spaces_sse2(input, start) }
}

#[target_feature(enable = "sse2")]
unsafe fn count_leading_spaces_sse2(input: &[u8], start: usize) -> usize {
    let data = &input[start..];
    let len = data.len();
    let mut offset = 0;

    let space_vec = _mm_set1_epi8(b' ' as i8);

    // Process 16-byte chunks
    while offset + 16 <= len {
        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());

        // Compare against space
        let matches = _mm_cmpeq_epi8(chunk, space_vec);

        // Extract bitmask (one bit per byte)
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0xFFFF {
            // Found a non-space - count trailing ones (consecutive spaces from start)
            return offset + (!mask).trailing_zeros() as usize;
        }

        offset += 16;
    }

    // Handle remaining bytes
    offset + data[offset..].iter().take_while(|&&b| b == b' ').count()
}

#[cfg(any(test, feature = "std"))]
#[target_feature(enable = "avx2")]
unsafe fn count_leading_spaces_avx2(input: &[u8], start: usize) -> usize {
    let data = &input[start..];
    let len = data.len();
    let mut offset = 0;

    let space_vec = _mm256_set1_epi8(b' ' as i8);

    // Process 32-byte chunks
    while offset + 32 <= len {
        let chunk = _mm256_loadu_si256(data.as_ptr().add(offset).cast::<__m256i>());

        // Compare against space
        let matches = _mm256_cmpeq_epi8(chunk, space_vec);

        // Extract bitmask (one bit per byte)
        let mask = _mm256_movemask_epi8(matches) as u32;

        if mask != 0xFFFF_FFFF {
            // Found a non-space - count trailing ones (consecutive spaces from start)
            return offset + (!mask).trailing_zeros() as usize;
        }

        offset += 32;
    }

    // Handle remaining bytes (16-31 bytes) with SSE2
    if offset + 16 <= len {
        let space_vec_sse = _mm_set1_epi8(b' ' as i8);
        let chunk = _mm_loadu_si128(data.as_ptr().add(offset).cast::<__m128i>());
        let matches = _mm_cmpeq_epi8(chunk, space_vec_sse);
        let mask = _mm_movemask_epi8(matches) as u32;

        if mask != 0xFFFF {
            return offset + (!mask).trailing_zeros() as usize;
        }
        offset += 16;
    }

    // Handle remaining bytes (< 16)
    offset + data[offset..].iter().take_while(|&&b| b == b' ').count()
}

// ============================================================================
// Block Scalar Optimization
// ============================================================================

/// Find the end of a block scalar by scanning for a line with insufficient indentation.
///
/// Uses SIMD to find newlines and check indentation efficiently.
/// Returns the position where the block ends (start of line with insufficient indent),
/// or input.len() if EOF is reached.
#[inline]
pub fn find_block_scalar_end(input: &[u8], start: usize, min_indent: usize) -> Option<usize> {
    if start >= input.len() {
        return Some(input.len());
    }

    #[cfg(any(test, feature = "std"))]
    {
        if avx2_enabled() {
            return Some(unsafe { find_block_scalar_end_avx2(input, start, min_indent) });
        }
    }

    // Fall back to SSE2
    Some(unsafe { find_block_scalar_end_sse2(input, start, min_indent) })
}

#[cfg(any(test, feature = "std"))]
#[target_feature(enable = "avx2")]
unsafe fn find_block_scalar_end_avx2(input: &[u8], start: usize, min_indent: usize) -> usize {
    let newline_vec = _mm256_set1_epi8(b'\n' as i8);
    let carriage_return_vec = _mm256_set1_epi8(b'\r' as i8);
    let space_vec = _mm256_set1_epi8(b' ' as i8);

    let mut pos = start;

    // Process in 32-byte chunks, looking for newlines
    while pos + 32 < input.len() {
        let chunk = _mm256_loadu_si256(input.as_ptr().add(pos).cast::<__m256i>());
        // Match either line-break byte (#324). A CRLF sets both bits; the CR's
        // "next line" is the LF itself, which the empty-line guard below skips.
        let nl_matches = _mm256_or_si256(
            _mm256_cmpeq_epi8(chunk, newline_vec),
            _mm256_cmpeq_epi8(chunk, carriage_return_vec),
        );
        let mut nl_mask = _mm256_movemask_epi8(nl_matches) as u32;

        if nl_mask != 0 {
            // Found newline(s) in this chunk - check indentation after each
            while nl_mask != 0 {
                let offset = nl_mask.trailing_zeros() as usize;
                let line_start = pos + offset + 1; // Position after newline

                if line_start >= input.len() {
                    return input.len(); // EOF
                }

                // Count leading spaces on next line
                let mut indent = 0;
                let remaining = input.len() - line_start;

                // Use SIMD to count spaces
                if remaining >= 32 {
                    let next_chunk =
                        _mm256_loadu_si256(input.as_ptr().add(line_start).cast::<__m256i>());
                    let space_matches = _mm256_cmpeq_epi8(next_chunk, space_vec);
                    let space_mask = _mm256_movemask_epi8(space_matches) as u32;

                    if space_mask != 0xFFFF_FFFF {
                        indent = (!space_mask).trailing_zeros() as usize;
                    } else {
                        indent = 32;
                        // Continue counting if all 32 were spaces
                        let mut check_pos = line_start + 32;
                        while check_pos < input.len() && input[check_pos] == b' ' {
                            indent += 1;
                            check_pos += 1;
                        }
                    }
                } else {
                    // Less than 32 bytes remaining, count scalar
                    while line_start + indent < input.len() && input[line_start + indent] == b' ' {
                        indent += 1;
                    }
                }

                // Check if this line has sufficient indent
                if line_start + indent < input.len() {
                    let next_char = input[line_start + indent];
                    if next_char != b'\n' && next_char != b'\r' && indent < min_indent {
                        // Content at insufficient indent - block ends here
                        return line_start;
                    }
                }

                // Clear this bit and check next newline
                nl_mask &= nl_mask - 1;
            }
        }

        pos += 32;
    }

    // Handle remainder with scalar code
    find_block_scalar_end_scalar(input, pos, min_indent)
}

#[target_feature(enable = "sse2")]
unsafe fn find_block_scalar_end_sse2(input: &[u8], start: usize, min_indent: usize) -> usize {
    let newline_vec = _mm_set1_epi8(b'\n' as i8);
    let carriage_return_vec = _mm_set1_epi8(b'\r' as i8);
    let space_vec = _mm_set1_epi8(b' ' as i8);

    let mut pos = start;

    // Process in 16-byte chunks
    while pos + 16 < input.len() {
        let chunk = _mm_loadu_si128(input.as_ptr().add(pos).cast::<__m128i>());
        // Match either line-break byte — see the AVX2 path (#324).
        let nl_matches = _mm_or_si128(
            _mm_cmpeq_epi8(chunk, newline_vec),
            _mm_cmpeq_epi8(chunk, carriage_return_vec),
        );
        let mut nl_mask = _mm_movemask_epi8(nl_matches) as u32;

        if nl_mask != 0 {
            while nl_mask != 0 {
                let offset = nl_mask.trailing_zeros() as usize;
                let line_start = pos + offset + 1;

                if line_start >= input.len() {
                    return input.len();
                }

                // Count leading spaces (SSE2 version)
                let mut indent = 0;
                let remaining = input.len() - line_start;

                if remaining >= 16 {
                    let next_chunk =
                        _mm_loadu_si128(input.as_ptr().add(line_start).cast::<__m128i>());
                    let space_matches = _mm_cmpeq_epi8(next_chunk, space_vec);
                    let space_mask = _mm_movemask_epi8(space_matches) as u32;

                    if space_mask != 0xFFFF {
                        indent = (!space_mask).trailing_zeros() as usize;
                    } else {
                        indent = 16;
                        let mut check_pos = line_start + 16;
                        while check_pos < input.len() && input[check_pos] == b' ' {
                            indent += 1;
                            check_pos += 1;
                        }
                    }
                } else {
                    while line_start + indent < input.len() && input[line_start + indent] == b' ' {
                        indent += 1;
                    }
                }

                if line_start + indent < input.len() {
                    let next_char = input[line_start + indent];
                    if next_char != b'\n' && next_char != b'\r' && indent < min_indent {
                        return line_start;
                    }
                }

                nl_mask &= nl_mask - 1;
            }
        }

        pos += 16;
    }

    find_block_scalar_end_scalar(input, pos, min_indent)
}

// ============================================================================
// Anchor/Alias Name Parsing (P4 Optimization)
// ============================================================================

/// Parse anchor/alias name using AVX2 SIMD to find terminator characters.
///
/// Searches for YAML anchor name terminators:
/// - Whitespace: space, tab, newline, CR
/// - Flow indicators: [ ] { } ,
/// - Colons followed by whitespace (a bare `:` is a legal name character,
///   mirroring [`super::neon::parse_anchor_name_neon`] and
///   [`parse_anchor_name_scalar`] — see #404's follow-up fix: this function
///   used to treat every `:` as an unconditional terminator, which shrank an
///   anchor name like `:@*!$"<foo>` to empty and made an alias to it read as
///   unresolved).
///
/// Returns the position of the first terminator, or end of input.
#[target_feature(enable = "avx2")]
unsafe fn parse_anchor_name_avx2(input: &[u8], start: usize) -> usize {
    let len = input.len();
    if start >= len {
        return start;
    }

    let mut pos = start;
    let end = len;

    // Prepare comparison vectors for all terminator characters
    let space = _mm256_set1_epi8(b' ' as i8);
    let tab = _mm256_set1_epi8(b'\t' as i8);
    let newline = _mm256_set1_epi8(b'\n' as i8);
    let cr = _mm256_set1_epi8(b'\r' as i8);
    let lbracket = _mm256_set1_epi8(b'[' as i8);
    let rbracket = _mm256_set1_epi8(b']' as i8);
    let lbrace = _mm256_set1_epi8(b'{' as i8);
    let rbrace = _mm256_set1_epi8(b'}' as i8);
    let comma = _mm256_set1_epi8(b',' as i8);
    let colon = _mm256_set1_epi8(b':' as i8);

    // Process 32 bytes at a time with AVX2
    while pos + 32 <= end {
        let chunk = _mm256_loadu_si256(input.as_ptr().add(pos).cast::<__m256i>());

        // Check for all terminator types
        let is_space = _mm256_cmpeq_epi8(chunk, space);
        let is_tab = _mm256_cmpeq_epi8(chunk, tab);
        let is_newline = _mm256_cmpeq_epi8(chunk, newline);
        let is_cr = _mm256_cmpeq_epi8(chunk, cr);
        let is_lbracket = _mm256_cmpeq_epi8(chunk, lbracket);
        let is_rbracket = _mm256_cmpeq_epi8(chunk, rbracket);
        let is_lbrace = _mm256_cmpeq_epi8(chunk, lbrace);
        let is_rbrace = _mm256_cmpeq_epi8(chunk, rbrace);
        let is_comma = _mm256_cmpeq_epi8(chunk, comma);
        let is_colon = _mm256_cmpeq_epi8(chunk, colon);

        // Whitespace and flow indicators are unconditional terminators. A
        // colon is only a terminator when the byte after it is whitespace, so
        // it cannot be decided from this chunk alone — resolve it below.
        let ws = _mm256_or_si256(is_space, is_tab);
        let ws = _mm256_or_si256(ws, is_newline);
        let ws = _mm256_or_si256(ws, is_cr);

        let flow = _mm256_or_si256(is_lbracket, is_rbracket);
        let flow = _mm256_or_si256(flow, is_lbrace);
        let flow = _mm256_or_si256(flow, is_rbrace);
        let flow = _mm256_or_si256(flow, is_comma);

        let definite = _mm256_or_si256(ws, flow);

        let definite_mask = _mm256_movemask_epi8(definite) as u32;
        let colon_mask = _mm256_movemask_epi8(is_colon) as u32;
        let combined_mask = definite_mask | colon_mask;

        if combined_mask != 0 {
            let first_pos = combined_mask.trailing_zeros() as usize;

            // A definite terminator at or before the first colon candidate
            // wins outright — it needs no lookahead.
            if (definite_mask >> first_pos) & 1 != 0 {
                return pos + first_pos;
            }

            // The first candidate is a colon: it terminates only if the very
            // next byte is whitespace.
            let colon_pos = pos + first_pos;
            if colon_pos + 1 < end {
                if let b' ' | b'\t' | b'\n' | b'\r' = input[colon_pos + 1] {
                    return colon_pos;
                }
            }

            // Not a terminator — the colon is a name character. Hand the rest
            // of the scan to the scalar version rather than re-deriving the
            // same colon-lookahead rule in SIMD for every subsequent byte.
            return parse_anchor_name_scalar(input, colon_pos + 1);
        }

        pos += 32;
    }

    // Handle remaining bytes with scalar fallback
    parse_anchor_name_scalar(input, pos)
}

/// Public API: Parse anchor/alias name with runtime SIMD dispatch.
///
/// Returns the position of the first terminator character.
#[inline]
pub fn parse_anchor_name(input: &[u8], start: usize) -> usize {
    // Use SIMD for longer names (16+ bytes expected)
    if start + 16 <= input.len() {
        #[cfg(any(test, feature = "std"))]
        {
            if avx2_enabled() {
                return unsafe { parse_anchor_name_avx2(input, start) };
            }
        }

        #[cfg(not(any(test, feature = "std")))]
        {
            return unsafe { parse_anchor_name_avx2(input, start) };
        }
    }

    // Fallback to scalar for short names or no SIMD
    parse_anchor_name_scalar(input, start)
}

#[cfg(test)]
mod tests;
