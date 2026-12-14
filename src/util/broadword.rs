#![allow(unsafe_code)] // dispatches to PDEP/BDEP intrinsics for select-in-word
//! Broadword (SWAR) algorithms for bit manipulation.
//!
//! These algorithms operate on 64-bit words using SIMD-within-a-register techniques,
//! providing efficient bit operations without requiring hardware SIMD support.

use crate::util::table::select_in_byte;

/// Constant with 1 in each byte's LSB position.
#[allow(dead_code)] // STYLE-0005: broadword mask constant; unused under some feature combos
pub const L8: u64 = 0x0101_0101_0101_0101;

/// Constant with 1 in each byte's MSB position.
#[allow(dead_code)] // STYLE-0005: broadword mask constant; unused under some feature combos
pub const H8: u64 = 0x8080_8080_8080_8080;

/// Select the k-th set bit (0-indexed) in a 64-bit word.
///
/// Returns the bit position (0-63), or 64 if there are fewer than k+1 set bits.
///
/// Uses hardware acceleration when available:
/// - x86_64 with fast BMI2: PDEP instruction for O(1) performance
/// - ARM64 with SVE2-BITPERM: BDEP instruction for O(1) performance
/// - Otherwise: CTZ loop (O(k) but efficient for small k)
///
/// # Performance
///
/// | Platform | Method | k=0 | k=31 | k=63 |
/// |----------|--------|-----|------|------|
/// | x86_64 (Zen 3+) | PDEP | ~2 ns | ~2 ns | ~2 ns |
/// | ARM64 (Graviton 4) | BDEP | 1.8 ns | 1.8 ns | 1.8 ns |
/// | Any | CTZ loop | ~1 ns | ~12 ns | ~28 ns |
///
/// Hardware select is 5-17x faster for k > 0.
#[inline]
pub fn select_in_word(x: u64, k: u32) -> u32 {
    if k == 0 {
        return x.trailing_zeros();
    }

    // x86_64 with fast BMI2 (Intel Haswell+, AMD Zen 3+)
    #[cfg(all(target_arch = "x86_64", any(feature = "std", test)))]
    {
        use core::sync::atomic::{AtomicU8, Ordering};

        // Cache the feature detection result
        // 0 = unknown, 1 = fast BMI2 available, 2 = not available
        static HAS_FAST_BMI2: AtomicU8 = AtomicU8::new(0);

        let has_fast_bmi2 = match HAS_FAST_BMI2.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => {
                let detected = crate::util::simd::x86::has_fast_bmi2();
                HAS_FAST_BMI2.store(if detected { 1 } else { 2 }, Ordering::Relaxed);
                detected
            }
        };

        if has_fast_bmi2 {
            // SAFETY: has_fast_bmi2() verified BMI2 is available
            return unsafe { crate::util::simd::x86::select_in_word_pdep(x, k) };
        }
    }

    // ARM64 with SVE2-BITPERM (Graviton 4, Azure Cobalt 100)
    #[cfg(all(target_arch = "aarch64", feature = "std"))]
    {
        use core::sync::atomic::{AtomicU8, Ordering};

        // Cache the feature detection result
        // 0 = unknown, 1 = BDEP available, 2 = BDEP not available
        static HAS_BDEP: AtomicU8 = AtomicU8::new(0);

        let has_bdep = match HAS_BDEP.load(Ordering::Relaxed) {
            1 => true,
            2 => false,
            _ => {
                let detected = std::arch::is_aarch64_feature_detected!("sve2-bitperm");
                HAS_BDEP.store(if detected { 1 } else { 2 }, Ordering::Relaxed);
                detected
            }
        };

        if has_bdep {
            // SAFETY: We just verified sve2-bitperm is available
            return unsafe { crate::util::simd::sve2::select_in_word_bdep(x, k) };
        }
    }

    if k < 4 {
        return select_in_word_ctz(x, k);
    }
    select_in_word_broadword(x, k)
}

/// Select using CTZ (count trailing zeros) loop.
///
/// This is the fallback implementation when BDEP is not available.
/// It's O(k) but very efficient for small k values.
#[inline]
fn select_in_word_ctz(x: u64, k: u32) -> u32 {
    let mut val = x;
    let mut remaining = k;

    loop {
        if val == 0 {
            return 64;
        }
        let t = val.trailing_zeros();
        if remaining == 0 {
            return t;
        }
        remaining -= 1;
        val &= val - 1; // Clear lowest set bit
    }
}

/// Select the k-th set bit using broadword/SWAR algorithm.
///
/// This implementation uses the broadword/SWAR technique from Vigna's paper.
/// It computes byte popcounts and prefix sums in parallel, then uses a lookup
/// table for the final byte.
///
/// # Performance (Apple M1 Max)
///
/// Broadword is faster than CTZ loop for k≥4:
/// - k=0-1: CTZ wins (0.7-1.0 ns vs 1.5-1.8 ns)
/// - k=4+: Broadword wins, gap widens with k
/// - k=31: 12.4 ns (CTZ) vs 3.6 ns (Broadword) = 3.4× faster
/// - k=63: 28.1 ns (CTZ) vs 4.6 ns (Broadword) = 6.1× faster
///
/// For Elias-Fano `select1` where k averages ~32, broadword is ~3× faster.
#[inline]
pub fn select_in_word_broadword(x: u64, k: u32) -> u32 {
    const L8: u64 = 0x0101_0101_0101_0101;
    const H8: u64 = 0x8080_8080_8080_8080;

    // Parallel byte popcounts (each byte in 0..=8) followed by wrapping_mul(L8)
    // inclusive prefix sums (each byte in 0..=64, MSB always 0; top byte is total popcount).
    let s = x - ((x >> 1) & 0x5555_5555_5555_5555);
    let s = (s & 0x3333_3333_3333_3333) + ((s >> 2) & 0x3333_3333_3333_3333);
    let s = ((s + (s >> 4)) & 0x0F0F_0F0F_0F0F_0F0F).wrapping_mul(L8);

    if k >= (s >> 56) as u32 {
        return 64;
    }

    // Parallel byte compare: bit 7 of byte i is 1 iff prefix[i] >= k + 1 (i.e. > k).
    // Since prefix is non-decreasing and prefix[7] > k, the lowest set bit is at
    // `8 * byte_idx + 7`, so `trailing_zeros() - 7 == 8 * byte_idx`.
    let k_broad = (u64::from(k) + 1).wrapping_mul(L8);
    let cmp = ((s | H8) - k_broad) & H8;
    let byte_offset = cmp.trailing_zeros() - 7;

    // `(s << 8) >> byte_offset` places prefix[byte_idx - 1] (or 0 when byte_idx == 0) in byte 0.
    let before = (((s << 8) >> byte_offset) & 0xFF) as u32;
    let target_byte = ((x >> byte_offset) & 0xFF) as u8;
    byte_offset + select_in_byte(target_byte, k - before)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_select_in_word_first_bit() {
        assert_eq!(select_in_word(0b1, 0), 0);
        assert_eq!(select_in_word(0b10, 0), 1);
        assert_eq!(select_in_word(0b100, 0), 2);
        assert_eq!(select_in_word(1 << 63, 0), 63);
    }

    #[test]
    fn test_select_in_word_multiple() {
        let word = 0b1010_1010u64;
        assert_eq!(select_in_word(word, 0), 1);
        assert_eq!(select_in_word(word, 1), 3);
        assert_eq!(select_in_word(word, 2), 5);
        assert_eq!(select_in_word(word, 3), 7);
        assert_eq!(select_in_word(word, 4), 64); // Not found
    }

    #[test]
    fn test_select_in_word_all_ones() {
        let word = u64::MAX;
        for k in 0..64 {
            assert_eq!(select_in_word(word, k), k, "k={k}");
        }
        assert_eq!(select_in_word(word, 64), 64);
    }

    #[test]
    fn test_select_in_word_zero() {
        assert_eq!(select_in_word(0, 0), 64);
    }

    #[test]
    fn test_select_in_word_high_bits() {
        let word = 1u64 << 63;
        assert_eq!(select_in_word(word, 0), 63);
        assert_eq!(select_in_word(word, 1), 64);
    }

    #[test]
    fn test_select_in_word_cross_byte_boundary() {
        // Bits at positions 7 and 8 (across first byte boundary)
        let word = 0b1_1000_0000u64;
        assert_eq!(select_in_word(word, 0), 7);
        assert_eq!(select_in_word(word, 1), 8);
    }

    #[test]
    fn test_select_in_word_broadword_matches() {
        // Verify broadword algorithm matches CTZ loop
        for &word in &[
            0u64,
            1,
            0xFF,
            0x8000_0000_0000_0000,
            0xFFFF_FFFF_FFFF_FFFF,
            0xAAAA_AAAA_AAAA_AAAA,
            0x1234_5678_9ABC_DEF0,
        ] {
            let pop = word.count_ones();
            for k in 0..=pop {
                assert_eq!(
                    select_in_word(word, k),
                    select_in_word_broadword(word, k),
                    "word={word:#x}, k={k}"
                );
            }
        }
    }

    #[test]
    fn test_select_in_word_exhaustive_small() {
        // Test all 16-bit patterns
        for word in 0u64..=0xFFFF {
            let pop = word.count_ones();
            for k in 0..pop {
                let pos = select_in_word(word, k);
                assert!(pos < 64, "word={word:#x}, k={k}");
                // Verify this is actually the k-th bit
                let bits_before = (word & ((1 << pos) - 1)).count_ones();
                assert_eq!(bits_before, k, "word={word:#x}, k={k}, pos={pos}");
                // Verify bit is set
                assert_eq!((word >> pos) & 1, 1);
            }
            // Beyond popcount should return 64
            assert_eq!(select_in_word(word, pop), 64);
        }
    }

    #[test]
    fn test_select_in_word_broadword_matches_ctz_random_and_edges() {
        let mut state = 0x9E37_79B9_7F4A_7C15u64;
        for i in 0..2048u32 {
            let word = match i {
                0 => 0,
                1 => u64::MAX,
                2 => 0x8080_8080_8080_8080,
                3 => 0x0101_0101_0101_0101,
                4 => 0x00FF_00FF_00FF_00FF,
                5 => 0xFF00_FF00_FF00_FF00,
                6..=69 => 1u64 << (i - 6),
                _ => {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state
                }
            };
            let pop = word.count_ones();
            for k in 0..=pop.min(64) {
                let ctz = select_in_word_ctz(word, k);
                assert_eq!(
                    select_in_word_broadword(word, k),
                    ctz,
                    "broadword mismatch word={word:#x} k={k}"
                );
                assert_eq!(
                    select_in_word(word, k),
                    ctz,
                    "select_in_word mismatch word={word:#x} k={k}"
                );
            }
            assert_eq!(select_in_word_broadword(word, 64), 64);
            assert_eq!(select_in_word(word, 64), 64);
        }
    }
}
