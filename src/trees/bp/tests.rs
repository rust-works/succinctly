use super::*;

// ========================================================================
// Phase 1: Word-level tests
// ========================================================================

// Bit pattern reference:
// "()" = open at pos 0, close at pos 1 = 0b01 (bit 0 = 1, bit 1 = 0)
// "(())" = open at 0, open at 1, close at 2, close at 3 = 0b0011
// "(()())" = open at 0, open at 1, close at 2, open at 3, close at 4, close at 5
//         = bits: 1 1 0 1 0 0 = 0b001011

#[test]
fn test_find_unmatched_close_simple() {
    // Note: find_unmatched_close_in_word scans all 64 bits.
    // Unused high bits are 0s (closes), so small test values need padding.
    // Use u64::MAX with low bits cleared to represent "opens" in unused positions.

    // Full word of closes - first unmatched at position 0
    assert_eq!(find_unmatched_close_in_word(0), 0);

    // Full word of opens - no unmatched close
    assert_eq!(find_unmatched_close_in_word(u64::MAX), 64);

    // "()" padded with opens: opens in high bits
    // Positions 0-1: "()", positions 2-63: all opens
    // 0b01 | (all ones from bit 2 onwards) = 0xFFFF_FFFF_FFFF_FFFD
    let pattern = 0b01 | (u64::MAX << 2);
    assert_eq!(find_unmatched_close_in_word(pattern), 64); // balanced prefix, opens after
}

#[test]
fn test_find_unmatched_close_nested() {
    // "(())" padded with opens in high bits
    // Pattern: 0b0011 in low 4 bits, opens (1s) in bits 4-63
    let pattern = 0b0011 | (u64::MAX << 4);
    assert_eq!(find_unmatched_close_in_word(pattern), 64);

    // "(()" = 0b011 padded with opens
    let pattern = 0b011 | (u64::MAX << 3);
    assert_eq!(find_unmatched_close_in_word(pattern), 64);
}

#[test]
fn test_find_unmatched_close_with_extra() {
    // "())" padded with opens in high bits
    // Pattern: 0b001 in low 3 bits (open, close, close)
    // Unmatched close at position 2
    let pattern = 0b001 | (u64::MAX << 3);
    assert_eq!(find_unmatched_close_in_word(pattern), 2);

    // "(()))" padded with opens
    // Pattern: 0b00011 in low 5 bits
    // Unmatched close at position 4
    let pattern = 0b00011 | (u64::MAX << 5);
    assert_eq!(find_unmatched_close_in_word(pattern), 4);
}

#[test]
fn test_find_close_in_word_simple() {
    // "()" = 0b01 - open at 0, close at 1
    assert_eq!(find_close_in_word(0b01, 0), Some(1));
}

#[test]
fn test_find_close_in_word_nested() {
    // "(())" = 0b0011 - opens at 0,1; closes at 2,3
    assert_eq!(find_close_in_word(0b0011, 0), Some(3)); // outer
    assert_eq!(find_close_in_word(0b0011, 1), Some(2)); // inner
}

#[test]
fn test_find_close_in_word_sequential() {
    // "()()" = 0b0101 - opens at 0,2; closes at 1,3
    assert_eq!(find_close_in_word(0b0101, 0), Some(1));
    assert_eq!(find_close_in_word(0b0101, 2), Some(3));
}

#[test]
fn test_find_close_in_word_complex() {
    // "(()())" = opens at 0,1,3; closes at 2,4,5
    // bits: pos0=1, pos1=1, pos2=0, pos3=1, pos4=0, pos5=0
    // binary: 0b001011
    assert_eq!(find_close_in_word(0b001011, 0), Some(5)); // outer
    assert_eq!(find_close_in_word(0b001011, 1), Some(2)); // first inner
    assert_eq!(find_close_in_word(0b001011, 3), Some(4)); // second inner
}

#[test]
fn test_find_close_in_word_at_close() {
    // "()" = 0b01 - if we ask at close position 1, returns 1
    assert_eq!(find_close_in_word(0b01, 1), Some(1));
}

#[test]
fn test_find_close_in_word_beyond_word() {
    // "(" padded with opens - no matching close in word
    // Pattern is all 1s (all opens), so excess never goes negative
    assert_eq!(find_close_in_word(u64::MAX, 0), None);

    // "((" padded with opens - neither has matching close in word
    assert_eq!(find_close_in_word(u64::MAX, 0), None);
    assert_eq!(find_close_in_word(u64::MAX, 1), None);
}

// ========================================================================
// Phase 1: Vector-level tests
// ========================================================================

#[test]
fn test_find_close_single_word() {
    // "(()())" = 0b001011
    let words = vec![0b001011u64];
    assert_eq!(find_close(&words, 6, 0), Some(5)); // outer
    assert_eq!(find_close(&words, 6, 1), Some(2)); // first inner
    assert_eq!(find_close(&words, 6, 3), Some(4)); // second inner
}

#[test]
fn test_find_close_multi_word() {
    // 64 opens followed by 64 closes
    let words = vec![u64::MAX, 0u64];
    let len = 128;

    // First open (bit 0) matches close at bit 127
    assert_eq!(find_close(&words, len, 0), Some(127));

    // Second open (bit 1) matches close at bit 126
    assert_eq!(find_close(&words, len, 1), Some(126));

    // Last open (bit 63) matches close at bit 64
    assert_eq!(find_close(&words, len, 63), Some(64));
}

#[test]
fn test_find_close_at_close_returns_none() {
    // "(()())" = 0b001011 - closes at positions 2, 4, 5
    let words = vec![0b001011u64];
    assert_eq!(find_close(&words, 6, 2), None);
    assert_eq!(find_close(&words, 6, 4), None);
    assert_eq!(find_close(&words, 6, 5), None);
}

#[test]
fn test_find_open_single_word() {
    // "(()())" = 0b001011 - opens at 0,1,3; closes at 2,4,5
    let words = vec![0b001011u64];
    assert_eq!(find_open(&words, 6, 5), Some(0)); // close at 5 matches open at 0
    assert_eq!(find_open(&words, 6, 2), Some(1)); // close at 2 matches open at 1
    assert_eq!(find_open(&words, 6, 4), Some(3)); // close at 4 matches open at 3
}

#[test]
fn test_find_open_at_open_returns_none() {
    // "(()())" = 0b001011
    let words = vec![0b001011u64];
    assert_eq!(find_open(&words, 6, 0), None);
    assert_eq!(find_open(&words, 6, 1), None);
    assert_eq!(find_open(&words, 6, 3), None);
}

#[test]
fn test_enclose_simple() {
    // "(())" = 0b0011 - opens at 0,1; closes at 2,3
    let words = vec![0b0011u64];

    // The inner open at position 1 is enclosed by the outer open at position 0
    assert_eq!(enclose(&words, 4, 1), Some(0));

    // The outer open at position 0 has no enclosing parent
    assert_eq!(enclose(&words, 4, 0), None);
}

#[test]
fn test_enclose_nested() {
    // "((()))" = opens at 0,1,2; closes at 3,4,5
    // bits: 1 1 1 0 0 0 = 0b000111
    let words = vec![0b000111u64];

    assert_eq!(enclose(&words, 6, 2), Some(1)); // innermost enclosed by middle
    assert_eq!(enclose(&words, 6, 1), Some(0)); // middle enclosed by outer
    assert_eq!(enclose(&words, 6, 0), None); // outer has no parent
}

// ========================================================================
// Phase 2: BalancedParens struct tests
// ========================================================================

/// #4217: a leaf written into a recycled buffer is the leaf `leaf()`
/// makes, whatever the buffer held, and `take_words` hands the buffer back.
#[test]
fn test_leaf_in_ignores_the_buffer_it_reuses_4217() {
    let fresh = BalancedParens::leaf();
    for dirty in [vec![], vec![u64::MAX; 9], vec![0b10]] {
        let reused = BalancedParens::leaf_in(dirty);
        assert_eq!(reused.words(), fresh.words());
        assert_eq!(reused.len(), fresh.len());
        assert_eq!(reused.total_ones(), fresh.total_ones());
        for p in 0..=4 {
            assert_eq!(reused.find_close(p), fresh.find_close(p), "find_close({p})");
            assert_eq!(reused.rank1(p), fresh.rank1(p), "rank1({p})");
        }
    }
    let mut leaf = BalancedParens::leaf_in(Vec::with_capacity(32));
    let words = leaf.take_words();
    assert_eq!(words, vec![0b01]);
    assert!(words.capacity() >= 32, "the buffer comes back, not a copy");
    assert_eq!(leaf.len(), 0);
}

/// #4154: `leaf()` skips the directories `new` builds, so every public
/// query must still answer as the built pair does -- at each position in
/// range and past the end.
#[test]
fn test_leaf_answers_like_the_built_pair_4154() {
    let leaf = BalancedParens::leaf();
    let built = BalancedParens::new(vec![0b01], 2);
    assert_eq!(leaf.words(), built.words());
    assert_eq!(leaf.len(), built.len());
    assert_eq!(leaf.is_empty(), built.is_empty());
    assert_eq!(leaf.total_ones(), built.total_ones());
    assert_eq!(leaf.total_zeros(), built.total_zeros());
    for p in 0..=130 {
        assert_eq!(leaf.is_open(p), built.is_open(p), "is_open({p})");
        assert_eq!(leaf.is_close(p), built.is_close(p), "is_close({p})");
        assert_eq!(leaf.rank1(p), built.rank1(p), "rank1({p})");
        assert_eq!(leaf.rank0(p), built.rank0(p), "rank0({p})");
        assert_eq!(leaf.excess(p), built.excess(p), "excess({p})");
        assert_eq!(leaf.find_close(p), built.find_close(p), "find_close({p})");
        assert_eq!(leaf.find_open(p), built.find_open(p), "find_open({p})");
        assert_eq!(leaf.enclose(p), built.enclose(p), "enclose({p})");
        assert_eq!(leaf.parent(p), built.parent(p), "parent({p})");
        assert_eq!(
            leaf.next_sibling(p),
            built.next_sibling(p),
            "next_sibling({p})"
        );
        assert_eq!(
            leaf.prev_sibling(p),
            built.prev_sibling(p),
            "prev_sibling({p})"
        );
        assert_eq!(
            leaf.first_child(p),
            built.first_child(p),
            "first_child({p})"
        );
        assert_eq!(leaf.depth(p), built.depth(p), "depth({p})");
        assert_eq!(
            leaf.subtree_size(p),
            built.subtree_size(p),
            "subtree_size({p})"
        );
        assert_eq!(leaf.select1(p), built.select1(p), "select1({p})");
        assert_eq!(leaf.select0(p), built.select0(p), "select0({p})");
    }
    assert_eq!(leaf.find_close(0), Some(1));
    assert_eq!(leaf.rank1(2), 1);
}

#[test]
fn test_balanced_parens_new() {
    // "(()())" = 0b001011
    let bp = BalancedParens::new(vec![0b001011u64], 6);
    assert_eq!(bp.len(), 6);
    assert!(!bp.is_empty());
}

#[test]
fn test_balanced_parens_empty() {
    let bp = BalancedParens::new(vec![], 0);
    assert_eq!(bp.len(), 0);
    assert!(bp.is_empty());
}

#[test]
fn test_balanced_parens_is_open_close() {
    // "(()())" = 0b001011 - opens at 0,1,3; closes at 2,4,5
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    assert!(bp.is_open(0));
    assert!(bp.is_open(1));
    assert!(bp.is_close(2));
    assert!(bp.is_open(3));
    assert!(bp.is_close(4));
    assert!(bp.is_close(5));
}

#[test]
fn test_balanced_parens_find_close() {
    // "(()())" = 0b001011
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    assert_eq!(bp.find_close(0), Some(5));
    assert_eq!(bp.find_close(1), Some(2));
    assert_eq!(bp.find_close(3), Some(4));

    // At close positions, returns None
    assert_eq!(bp.find_close(2), None);
    assert_eq!(bp.find_close(4), None);
    assert_eq!(bp.find_close(5), None);
}

#[test]
fn test_balanced_parens_find_open() {
    // "(()())" = 0b001011
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    assert_eq!(bp.find_open(5), Some(0));
    assert_eq!(bp.find_open(2), Some(1));
    assert_eq!(bp.find_open(4), Some(3));

    // At open positions, returns None
    assert_eq!(bp.find_open(0), None);
    assert_eq!(bp.find_open(1), None);
    assert_eq!(bp.find_open(3), None);
}

#[test]
fn test_balanced_parens_enclose() {
    // "(()())" = 0b001011
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    assert_eq!(bp.enclose(1), Some(0)); // inner open enclosed by outer
    assert_eq!(bp.enclose(3), Some(0)); // inner open enclosed by outer
    assert_eq!(bp.enclose(0), None); // root has no parent
}

#[test]
fn test_balanced_parens_navigation() {
    // "(()())" = 0b001011
    // Tree structure: root has two children
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    // First child of root (position 0)
    assert_eq!(bp.first_child(0), Some(1));

    // Next sibling of first child
    assert_eq!(bp.next_sibling(1), Some(3));

    // No next sibling for second child
    assert_eq!(bp.next_sibling(3), None);

    // Previous sibling: the inverse, `None` at a first child and the root
    assert_eq!(bp.prev_sibling(3), Some(1));
    assert_eq!(bp.prev_sibling(1), None);
    assert_eq!(bp.prev_sibling(0), None);
    // A close position is not a node
    assert_eq!(bp.prev_sibling(2), None);

    // Parent navigation
    assert_eq!(bp.parent(1), Some(0));
    assert_eq!(bp.parent(3), Some(0));
    assert_eq!(bp.parent(0), None);
}

#[test]
fn test_prev_sibling_skips_a_subtree() {
    // "((())())" : root, first child with one grandchild, second child
    //  positions: 0=( 1=( 2=( 3=) 4=) 5=( 6=) 7=)
    let bp = BalancedParens::new(vec![0b00100111u64], 8);
    assert_eq!(bp.next_sibling(1), Some(5));
    assert_eq!(bp.prev_sibling(5), Some(1));
    assert_eq!(bp.prev_sibling(2), None);
}

#[test]
fn test_balanced_parens_multi_word() {
    // 64 opens followed by 64 closes
    let words = vec![u64::MAX, 0u64];
    let bp = BalancedParens::new(words, 128);

    // Outermost: open at 0, close at 127
    assert_eq!(bp.find_close(0), Some(127));

    // Second level: open at 1, close at 126
    assert_eq!(bp.find_close(1), Some(126));

    // Last nested: open at 63, close at 64
    assert_eq!(bp.find_close(63), Some(64));
}

#[test]
fn test_balanced_parens_excess() {
    // "(())" = 0b0011 - opens at 0,1; closes at 2,3
    let bp = BalancedParens::new(vec![0b0011u64], 4);

    assert_eq!(bp.excess(0), 1); // after first open
    assert_eq!(bp.excess(1), 2); // after second open
    assert_eq!(bp.excess(2), 1); // after first close
    assert_eq!(bp.excess(3), 0); // after second close (balanced)
}

/// Build `depth` opens followed by `depth` closes: `(((...)))`.
/// The excess peaks at `depth` in the middle.
fn deeply_nested(depth: usize) -> (Vec<u64>, usize) {
    let total = 2 * depth;
    let mut words = vec![0u64; total.div_ceil(64)];
    for i in 0..depth {
        words[i / 64] |= 1u64 << (i % 64);
    }
    (words, total)
}

#[test]
fn test_bp_deep_nesting_navigation() {
    // Deep (but within the i16 excess range) nesting exercises the L1/L2
    // excess directory and multi-level find_close/find_open/enclose with a
    // test that actually runs. Complements the ignored #188 ceiling test.
    let depth = 1_000usize;
    let (words, len) = deeply_nested(depth);
    let bp = BalancedParens::new(words, len);
    assert_eq!(bp.excess(depth - 1), depth as i32);
    assert_eq!(bp.excess(len - 1), 0);
    assert_eq!(bp.find_close(0), Some(len - 1));
    assert_eq!(bp.find_close(depth - 1), Some(depth));
    assert_eq!(bp.find_open(len - 1), Some(0));
    assert_eq!(bp.find_open(depth), Some(depth - 1));
    assert_eq!(bp.enclose(depth - 1), Some(depth - 2));
    assert_eq!(bp.enclose(0), None);
}

#[test]
fn test_bp_nesting_beyond_i16_excess() {
    // Regression test for #188. Build a chain 40_000 deep (> i16::MAX) and
    // require navigation to stay correct past the boundary; see
    // test_bp_deep_nesting_navigation for the same assertions at a safe
    // depth. The L2 excess counters are i32 so this no longer overflows.
    let depth = 40_000usize;
    let (words, len) = deeply_nested(depth);
    let bp = BalancedParens::new(words, len);
    assert_eq!(bp.excess(depth - 1), depth as i32);
    assert_eq!(bp.find_close(32767), Some(len - 1 - 32767));
    assert_eq!(bp.enclose(33000), Some(32999));
}

#[test]
fn test_new_masks_stray_bits_in_final_word() {
    // "(())" (bits 0011) plus 60 stray 1-bits above len; new() must clear
    // them (#188).
    let word = 0b0011u64 | (u64::MAX << 4);
    let bp = BalancedParens::new(vec![word], 4);
    assert_eq!(bp.words()[0], 0b0011);
    assert_eq!(bp.total_ones(), 2);
    assert_eq!(bp.rank1(4), 2);
    assert_eq!(bp.find_close(0), Some(3));
}

#[test]
fn test_from_words_ignores_stray_bits() {
    // Borrowed storage keeps the stray bits, but counting must not see
    // them (#188).
    let words = [0b0011u64 | (u64::MAX << 4)];
    let bp = BalancedParens::<_, NoSelect>::from_words(&words[..], 4);
    assert_eq!(
        bp.words()[0],
        words[0],
        "borrowed words must not be mutated"
    );
    assert_eq!(bp.total_ones(), 2);
    assert_eq!(bp.rank1(4), 2);
    assert_eq!(bp.find_close(0), Some(3));
}

#[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
#[test]
fn test_from_words_with_select_stray_bits() {
    // Two all-ones words with len = 68: 68 valid 1-bits plus 60 stray
    // 1-bits above len in the final word. select1 must resolve every valid
    // k and reject the rest despite the strays (#188).
    let words = [u64::MAX, u64::MAX];
    let bp = BalancedParens::<_, WithSelect>::from_words_with_select(&words[..], 68);
    assert_eq!(bp.total_ones(), 68);
    for k in 0..68 {
        assert_eq!(bp.select1(k), Some(k), "select1({k})");
    }
    assert_eq!(bp.select1(68), None);
    assert_eq!(bp.select1(69), None);
}

// ========================================================================
// Select index space cost (#64 Step A)
// ========================================================================

/// Builds `((((...))))`-style nested parens: n opens then n closes.
fn balanced_words(pairs: usize) -> (Vec<u64>, usize) {
    let len = pairs * 2;
    let mut words = vec![0u64; len.div_ceil(64)];
    for i in 0..pairs {
        words[i / 64] |= 1u64 << (i % 64);
    }
    (words, len)
}

// ========================================================================
// WithCsPoppy equivalence and space (#64 Step B)
// ========================================================================

/// Bit patterns chosen to stress the block search: empty blocks to skip,
/// runs longer than the 256-one sample interval, and partial final blocks.
fn cspoppy_fixtures() -> Vec<(&'static str, Vec<u64>, usize)> {
    vec![
        ("empty", vec![], 0),
        ("single-word", vec![0b1011_0110u64], 8),
        ("all-zero", vec![0u64; 40], 40 * 64),
        ("all-ones", vec![u64::MAX; 40], 40 * 64),
        ("alternating", vec![0xAAAA_AAAA_AAAA_AAAAu64; 40], 40 * 64),
        // One bit per word: 8 ones per block, so samples span 32 blocks.
        ("one-per-word", vec![1u64; 600], 600 * 64),
        // One bit per 100 words: most blocks are empty, which is the case
        // the "last block with rank <= k" rule exists for.
        (
            "sparse-empty-blocks",
            (0..4000u64).map(|i| u64::from(i % 100 == 0)).collect(),
            4000 * 64,
        ),
        // Dense then a long empty run then dense again.
        (
            "clustered",
            (0..2000u64)
                .map(|i| {
                    if (300..=1700).contains(&i) {
                        0
                    } else {
                        u64::MAX
                    }
                })
                .collect(),
            2000 * 64,
        ),
        (
            "irregular",
            (0..500u64).map(|i| i.wrapping_mul(0x9E37_79B9)).collect(),
            500 * 64,
        ),
        // len not word-aligned, so the final word is partial.
        ("partial-final-word", vec![u64::MAX; 33], 33 * 64 - 17),
        // Exactly one rank block, and one bit past it.
        ("one-block", vec![u64::MAX; 8], 8 * 64),
        ("one-block-plus", vec![u64::MAX; 9], 9 * 64),
    ]
}

/// The gate for Step B: combined sampling must not change a single answer.
#[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
#[test]
fn test_cspoppy_matches_with_select() {
    for (label, words, len) in cspoppy_fixtures() {
        let old = BalancedParens::<_, WithSelect>::from_words_with_select(&words[..], len);
        let new = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], len);

        assert_eq!(new.total_ones(), old.total_ones(), "{label}: total_ones");

        for k in 0..old.total_ones() {
            assert_eq!(new.select1(k), old.select1(k), "{label}: select1({k})");
        }
        // Past the end, and far past it.
        assert_eq!(
            new.select1(old.total_ones()),
            old.select1(old.total_ones()),
            "{label}: select1(total_ones)"
        );
        assert_eq!(
            new.select1(old.total_ones() + 5000),
            old.select1(old.total_ones() + 5000),
            "{label}: select1 far past the end"
        );
    }
}

/// select1 must invert rank1 for every set bit.
#[test]
fn test_cspoppy_inverts_rank1() {
    for (label, words, len) in cspoppy_fixtures() {
        let bp = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], len);
        for k in 0..bp.total_ones() {
            let pos = bp
                .select1(k)
                .unwrap_or_else(|| panic!("{label}: select1({k}) = None"));
            assert!(pos < len, "{label}: select1({k}) = {pos} >= len {len}");
            assert!(bp.is_open(pos), "{label}: select1({k}) = {pos} is not a 1");
            assert_eq!(bp.rank1(pos), k, "{label}: rank1(select1({k}))");
        }
    }
}

/// Borrowed storage keeps stray 1-bits above `len`; they must not be
/// selectable, exactly as for `WithSelect` (#188).
#[test]
fn test_cspoppy_ignores_stray_bits() {
    let words = [u64::MAX, u64::MAX];
    let bp = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], 68);
    assert_eq!(bp.total_ones(), 68);
    for k in 0..68 {
        assert_eq!(bp.select1(k), Some(k), "select1({k})");
    }
    assert_eq!(bp.select1(68), None);
    assert_eq!(bp.select1(69), None);
}

#[test]
fn test_cspoppy_owned_constructor_masks_stray_bits() {
    let word = 0b0011u64 | (u64::MAX << 4);
    let bp = BalancedParens::new_with_cspoppy(vec![word], 4);
    assert_eq!(bp.words()[0], 0b0011, "owned words must be masked");
    assert_eq!(bp.total_ones(), 2);
    assert_eq!(bp.select1(0), Some(0));
    assert_eq!(bp.select1(1), Some(1));
    assert_eq!(bp.select1(2), None);
}

/// Step B's claim: a quarter of what the pair cost before Step A, half of
/// what it costs after — 6.25% of the bitmap at parenthesis density.
#[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
#[test]
fn test_cspoppy_index_is_half_of_with_select() {
    let pairs = 100_000;
    let (words, len) = balanced_words(pairs);
    let bitmap_bytes = words.len() * 8;

    let old = BalancedParens::new_with_select(words.clone(), len);
    let new = BalancedParens::new_with_cspoppy(words, len);

    assert_eq!(old.select_heap_size(), new.select_heap_size() * 2);
    assert_eq!(new.select_heap_size(), pairs.div_ceil(256) * 4);

    let ratio = new.select_heap_size() as f64 / bitmap_bytes as f64;
    assert!(
        (0.06..=0.065).contains(&ratio),
        "select index is {:.2}% of the bitmap, expected ~6.25%",
        ratio * 100.0
    );
}

// ========================================================================
// WithCsPoppy sample rate as a tuning knob (#601)
// ========================================================================

/// `new_with_cspoppy_config(.., Config::default())` must be indistinguishable
/// from the plain constructor: same memory, same answers.
#[test]
fn test_cspoppy_config_default_matches_plain_constructor() {
    let pairs = 10_000;
    let (words, len) = balanced_words(pairs);

    let plain = BalancedParens::new_with_cspoppy(words.clone(), len);
    let configured = BalancedParens::new_with_cspoppy_config(words, len, Config::default());

    assert_eq!(plain.select_heap_size(), configured.select_heap_size());
    for k in [0, 1, 255, 256, 257, pairs - 1] {
        assert_eq!(plain.select1(k), configured.select1(k), "select1({k})");
    }
}

/// A non-default sample rate must not change a single `select1` answer —
/// only the density of the index built to answer it.
#[test]
fn test_cspoppy_custom_rate_matches_default_answers() {
    for (label, words, len) in cspoppy_fixtures() {
        let default_rate =
            BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy(&words[..], len);

        for rate in [1u32, 64, 512, 8192] {
            let custom = BalancedParens::<_, WithCsPoppy>::from_words_with_cspoppy_config(
                &words[..],
                len,
                Config {
                    select_sample_rate: rate,
                },
            );

            assert_eq!(
                custom.total_ones(),
                default_rate.total_ones(),
                "{label} @ rate {rate}: total_ones"
            );
            for k in 0..default_rate.total_ones() {
                assert_eq!(
                    custom.select1(k),
                    default_rate.select1(k),
                    "{label} @ rate {rate}: select1({k})"
                );
            }
            assert_eq!(
                custom.select1(default_rate.total_ones()),
                default_rate.select1(default_rate.total_ones()),
                "{label} @ rate {rate}: select1(total_ones)"
            );
        }
    }
}

/// Halving the rate should roughly double the index; doubling it should
/// roughly halve it — the density relationship #601 documents.
#[test]
fn test_cspoppy_custom_rate_scales_heap_size() {
    let pairs = 100_000;
    let (words, len) = balanced_words(pairs);

    for rate in [64u32, 256, 512, 8192] {
        let bp = BalancedParens::new_with_cspoppy_config(
            words.clone(),
            len,
            Config {
                select_sample_rate: rate,
            },
        );
        assert_eq!(
            bp.select_heap_size(),
            pairs.div_ceil(rate as usize) * 4,
            "rate {rate}: unexpected select index size"
        );
    }
}

/// `index_heap_size` counts every index array at its documented width:
/// 3 bytes per word at L0, 4 per 32 words at L1, 8 per 1024 words at L2
/// and 12 per 8 words of rank directory, plus the select index. This is
/// the figure `docs/architecture/balanced-parens.md` quotes (#5026).
#[test]
fn test_index_heap_size_matches_documented_layout() {
    let pairs = 65_536;
    let (words, len) = balanced_words(pairs);
    let n = words.len();
    assert_eq!(n, 2048);

    let plain = BalancedParens::new(words.clone(), len);
    let expected = n * 3 + n / 32 * 4 + n / 1024 * 8 + n / 8 * 12;
    assert_eq!(plain.select_heap_size(), 0);
    assert_eq!(plain.index_heap_size(), expected);
    // 9,488 index bytes over a 16,384-byte bitmap: 57.9%.
    assert_eq!(expected * 1000 / (n * 8), 579);

    let cspoppy = BalancedParens::new_with_cspoppy(words, len);
    assert_eq!(cspoppy.select_heap_size(), pairs / 256 * 4);
    assert_eq!(
        cspoppy.index_heap_size(),
        expected + cspoppy.select_heap_size()
    );
}

/// A configured rate of 0 must not hang or panic; it behaves like rate 1
/// (matches `SelectIndex::build`'s guard).
#[test]
fn test_cspoppy_rate_zero_treated_as_one() {
    let (words, len) = balanced_words(100);
    let total_ones = len / 2;

    let zero = WithCsPoppy::build_with_rate(&words, total_ones, 0);
    let one = WithCsPoppy::build_with_rate(&words, total_ones, 1);

    assert_eq!(zero.rate(), 1);
    assert_eq!(zero.rate(), one.rate());
}

/// `Default` must produce an empty index at the crate's default rate, the
/// same starting point `#[derive(Default)]` gave before the rate field
/// existed.
#[test]
fn test_cspoppy_default() {
    let default = WithCsPoppy::default();
    assert_eq!(default.rate(), CS_POPPY_SAMPLE_RATE);
    assert_eq!(default.heap_size(), 0);
}

/// The `SelectSupport::build` trait method (used by any generic caller,
/// even though every concrete `WithCsPoppy` constructor in this crate
/// goes through `build_with_rate` directly) must match
/// `build_with_rate(.., CS_POPPY_SAMPLE_RATE)`.
#[test]
fn test_cspoppy_select_support_build_matches_default_rate() {
    for (label, words, len) in cspoppy_fixtures() {
        let indexed = BalancedParens::<_, NoSelect>::from_words(&words[..], len);
        let total_ones = indexed.total_ones();

        let via_trait = <WithCsPoppy as SelectSupport>::build(&words, total_ones);
        let via_rate = WithCsPoppy::build_with_rate(&words, total_ones, CS_POPPY_SAMPLE_RATE);

        assert_eq!(via_trait.rate(), via_rate.rate(), "{label}: rate");
        assert_eq!(
            via_trait.heap_size(),
            via_rate.heap_size(),
            "{label}: heap_size"
        );

        let ctx = BpSelectCtx {
            words: &words,
            len,
            total_ones,
            rank_l1: &indexed.rank_l1,
            rank_l2: &indexed.rank_l2,
        };
        for k in 0..total_ones {
            assert_eq!(
                via_trait.select1(ctx, k),
                via_rate.select1(ctx, k),
                "{label}: select1({k})"
            );
        }
    }
}

#[test]
fn test_no_select_is_zero_sized() {
    // JSON's path must stay free: NoSelect is a ZST and retains nothing.
    assert_eq!(core::mem::size_of::<NoSelect>(), 0);

    let (words, len) = balanced_words(50_000);
    let bp = BalancedParens::new(words, len);
    assert_eq!(bp.select_heap_size(), 0);
}

/// Step A's actual claim: at BP density the sampled index costs 12.5% of
/// the bitmap, not the 25% it cost with `u64` sample fields.
///
/// Balanced parens are exactly 50% ones, so with 8-byte entries every
/// `rate` ones the index is `8 * (len/2) / 256` bytes against a `len/8`
/// byte bitmap — one eighth.
#[allow(deprecated)] // STYLE-0004: deliberately exercises the deprecated WithSelect path
#[test]
fn test_select_index_costs_one_eighth_of_bitmap() {
    let pairs = 100_000;
    let (words, len) = balanced_words(pairs);
    let bitmap_bytes = words.len() * 8;

    let bp = BalancedParens::new_with_select(words, len);
    assert_eq!(bp.total_ones(), pairs);

    let select_bytes = bp.select_heap_size();
    assert!(select_bytes > 0, "test data must produce samples");

    // 8 bytes per sample, one sample per 256 ones.
    let expected = pairs.div_ceil(256) * 8;
    assert_eq!(select_bytes, expected);

    // 12.5% of the bitmap, within one sample's rounding.
    let ratio = select_bytes as f64 / bitmap_bytes as f64;
    assert!(
        (0.12..=0.13).contains(&ratio),
        "select index is {:.2}% of the bitmap, expected ~12.5%",
        ratio * 100.0
    );

    // Sanity: the narrowing did not break the queries it indexes.
    for k in [0, 1, 255, 256, 257, pairs - 1] {
        assert_eq!(bp.select1(k), Some(k), "select1({k})");
    }
    assert_eq!(bp.select1(pairs), None);
}

#[test]
#[should_panic(expected = "at most u32::MAX")]
#[cfg(target_pointer_width = "64")]
fn test_bp_len_guard_panics() {
    // The guard precedes the empty-words early return, so no allocation is
    // needed to exercise it (#188).
    let _ = BalancedParens::<_, NoSelect>::from_words(Vec::<u64>::new(), u32::MAX as usize + 1);
}

/// Build `(` + `pairs` copies of `()` + `)`: one outer pair wrapping a long
/// flat run of balanced pairs. Total length is `2 + 2 * pairs`, the nesting
/// depth never exceeds 2, and the running excess stays in `[1, 2]` across the
/// whole interior — it only returns to 0 at the final close. That keeps the
/// index counters far from the i16 ceiling (#188) while forcing `find_close`
/// from position 0 to traverse the entire sequence.
fn wrapped_flat_pairs(pairs: usize) -> (Vec<u64>, usize) {
    let total = 2 + 2 * pairs;
    let mut words = vec![0u64; total.div_ceil(64)];
    // Outer open at position 0.
    words[0] |= 1;
    // Interior pair `i` opens at the odd position `1 + 2*i`; its close (an
    // even position) is left as a 0 bit. The outer close at `total - 1` is
    // likewise a 0 bit.
    for i in 0..pairs {
        let open = 1 + 2 * i;
        words[open / 64] |= 1u64 << (open % 64);
    }
    (words, total)
}

#[test]
fn test_find_close_crosses_l2_block_boundary() {
    // Coverage stabilizer for issue #220: deterministically exercise the L2
    // hierarchical-navigation branches (`State::CheckL2` / `State::FromL2`)
    // of `find_close_from`, instead of relying on proptest randomly drawing
    // an input large enough to span a full L2 block (the source of the
    // flaky covered/uncovered flip on unrelated PRs).
    //
    // One L2 block spans 64 * FACTOR_L1 * FACTOR_L2 parens. Build a sequence
    // several L2 blocks long whose excess never drops to 0 until the very
    // end, so `find_close(0)` must skip whole L2 blocks to reach the match —
    // driving the scan through the L2 states on every run.
    const L2_SPAN: usize = 64 * FACTOR_L1 * FACTOR_L2;
    assert_eq!(L2_SPAN, 65_536);

    let (words, len) = wrapped_flat_pairs(100_000);
    assert!(
        len > 3 * L2_SPAN,
        "input must cross multiple L2 boundaries: len={len}, L2_SPAN={L2_SPAN}"
    );

    let bp = BalancedParens::new(words.clone(), len);

    // The outer open matches the very last close, having skipped every
    // interior L2 block along the way.
    assert_eq!(bp.find_close(0), Some(len - 1));

    // Accelerated result matches the linear-scan reference for opens sampled
    // across multiple L2 blocks (the outer pair plus interior pairs whose
    // close sits one position later).
    for p in [0usize, 1, L2_SPAN + 1, 2 * L2_SPAN + 1, len - 3] {
        assert!(bp.is_open(p), "sampled position {p} should be open");
        assert_eq!(
            bp.find_close(p),
            find_close(&words, len, p),
            "find_close({p}) mismatch: accelerated vs linear scan"
        );
    }
}

/// Coverage stabilizer, same rationale as
/// `test_find_close_crosses_l2_block_boundary` above (issue #220): the
/// remaining flaky branch is `find_close_from`'s `State::FromL2` landing
/// exactly at `len` after skipping a whole L2 block (i.e. the search runs
/// off the end of the structure right on an L2-aligned boundary), which
/// proptest only stumbles into by chance.
///
/// An all-opens bitvector spanning exactly two L2 blocks (2 * 65536 bits)
/// forces this deterministically: `find_close(0)` never finds a match, so
/// excess only grows and every level skips wholesale, and the second
/// (last) L2 block's skip lands pos exactly on `len`.
#[test]
fn test_find_close_l2_skip_lands_exactly_at_len() {
    const L2_SPAN: usize = 64 * FACTOR_L1 * FACTOR_L2;
    let len = 2 * L2_SPAN;
    let words = vec![u64::MAX; len / 64];

    let bp = BalancedParens::new(words.clone(), len);
    assert_eq!(bp.find_close(0), None);
    assert_eq!(
        bp.find_close(0),
        find_close(&words, len, 0),
        "find_close(0) mismatch: accelerated vs linear scan"
    );
}

#[test]
fn test_word_min_excess() {
    // "()" = 0b01 - open at 0, close at 1
    // After bit 0: excess = 1
    // After bit 1: excess = 0 (min reached)
    let (min, total) = word_min_excess(0b01, 2);
    assert_eq!(total, 0);
    assert_eq!(min, 0);

    // ")(" = 0b10 - close at 0, open at 1
    // After bit 0: excess = -1 (min)
    // After bit 1: excess = 0
    let (min, total) = word_min_excess(0b10, 2);
    assert_eq!(min, -1);
    assert_eq!(total, 0);

    // "((" = 0b11 - opens at 0,1
    let (min, total) = word_min_excess(0b11, 2);
    assert_eq!(min, 0); // never goes negative
    assert_eq!(total, 2);

    // "))" = 0b00 - closes at 0,1
    let (min, total) = word_min_excess(0b00, 2);
    assert_eq!(min, -2);
    assert_eq!(total, -2);
}

// ========================================================================
// Roundtrip tests
// ========================================================================

#[test]
fn test_find_close_open_roundtrip() {
    // "(()())" = 0b001011
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    // For each open, find_close then find_open should return to original
    for p in [0, 1, 3] {
        let close = bp.find_close(p).unwrap();
        let open = bp.find_open(close).unwrap();
        assert_eq!(open, p, "roundtrip failed for position {p}");
    }
}

#[test]
fn test_balanced_parens_matches_linear_scan() {
    // "(()())" = 0b001011
    let words = vec![0b001011u64];
    let len = 6;
    let bp = BalancedParens::new(words.clone(), len);

    for p in 0..len {
        if bp.is_open(p) {
            let bp_result = bp.find_close(p);
            let linear_result = find_close(&words, len, p);
            assert_eq!(bp_result, linear_result, "mismatch at position {p}");
        }
    }
}

// ========================================================================
// Depth tests (matching Haskell SimpleSpec)
// ========================================================================

#[test]
fn test_depth() {
    // "(()(()())) = 1101101000" in Haskell's bit order
    // Haskell uses 1-indexed positions, we use 0-indexed
    // Pattern: opens at 0,1,3,4,6; closes at 2,5,7,8,9
    // bits from LSB: 1 1 0 1 1 0 1 0 0 0 = 0b0001011011 = 91
    let bp = BalancedParens::new(vec![91u64], 10);

    // Haskell tests (1-indexed): depth 1=1, 2=2, 3=2, 4=2, 5=3, 6=3, 7=3, 8=3, 9=2, 10=1
    // Convert to 0-indexed: depth 0=1, 1=2, 2=2, 3=2, 4=3, 5=3, 6=3, 7=3, 8=2, 9=1
    assert_eq!(bp.depth(0), Some(1)); // depth 1 (root open)
    assert_eq!(bp.depth(1), Some(2)); // depth 2 (first child open)
    assert_eq!(bp.depth(2), Some(1)); // depth 1 (first child close - back to depth 1)
    assert_eq!(bp.depth(3), Some(2)); // depth 2 (second child open)
    assert_eq!(bp.depth(4), Some(3)); // depth 3 (grandchild open)
    assert_eq!(bp.depth(5), Some(2)); // depth 2 (grandchild close)
    assert_eq!(bp.depth(6), Some(3)); // depth 3 (another grandchild open)
    assert_eq!(bp.depth(7), Some(2)); // depth 2 (grandchild close)
    assert_eq!(bp.depth(8), Some(1)); // depth 1 (second child close)
    assert_eq!(bp.depth(9), Some(0)); // depth 0 (root close - balanced)
}

#[test]
fn test_depth_simple() {
    // "(())" = 0b0011
    let bp = BalancedParens::new(vec![0b0011u64], 4);

    assert_eq!(bp.depth(0), Some(1)); // first open
    assert_eq!(bp.depth(1), Some(2)); // nested open
    assert_eq!(bp.depth(2), Some(1)); // first close
    assert_eq!(bp.depth(3), Some(0)); // second close (balanced)
}

// ========================================================================
// Subtree size tests (matching Haskell SimpleSpec)
// ========================================================================

#[test]
fn test_subtree_size() {
    // "(()(()())) = 1101101000" = 91
    // Tree structure:
    //   0 (root)
    //   ├── 1 (first child, leaf)
    //   └── 3 (second child)
    //       ├── 4 (grandchild, leaf)
    //       └── 6 (grandchild, leaf)
    let bp = BalancedParens::new(vec![91u64], 10);

    // Haskell (1-indexed): subtreeSize 1=5, 2=1, 3=0, 4=3, 5=1, 6=0, 7=1, 8=0, 9=0, 10=0
    // In Haskell, subtreeSize seems to count nodes in subtree
    // Our formula: (close - open) / 2 = number of pairs in subtree (excluding self)

    // Position 0 (root open): close at 9, subtree_size = (9-0)/2 = 4 (4 descendant nodes)
    assert_eq!(bp.subtree_size(0), Some(4));

    // Position 1 (first child open): close at 2, subtree_size = (2-1)/2 = 0 (leaf)
    assert_eq!(bp.subtree_size(1), Some(0));

    // Position 2 is a close, should return None
    assert_eq!(bp.subtree_size(2), None);

    // Position 3 (second child open): close at 8, subtree_size = (8-3)/2 = 2 (2 grandchildren)
    assert_eq!(bp.subtree_size(3), Some(2));

    // Position 4 (grandchild open): close at 5, subtree_size = (5-4)/2 = 0 (leaf)
    assert_eq!(bp.subtree_size(4), Some(0));

    // Position 5 is a close
    assert_eq!(bp.subtree_size(5), None);

    // Position 6 (grandchild open): close at 7, subtree_size = (7-6)/2 = 0 (leaf)
    assert_eq!(bp.subtree_size(6), Some(0));
}

#[test]
fn test_subtree_size_simple() {
    // "(())" = 0b0011
    let bp = BalancedParens::new(vec![0b0011u64], 4);

    // Position 0 (outer open): close at 3, subtree_size = (3-0)/2 = 1
    assert_eq!(bp.subtree_size(0), Some(1));

    // Position 1 (inner open): close at 2, subtree_size = (2-1)/2 = 0 (leaf)
    assert_eq!(bp.subtree_size(1), Some(0));

    // Closes return None
    assert_eq!(bp.subtree_size(2), None);
    assert_eq!(bp.subtree_size(3), None);
}

#[test]
fn test_find_close_multi_word_regression() {
    // Regression test from property test failure - tests that accelerated
    // find_close matches linear scan for a multi-word bit vector
    let words: Vec<u64> = vec![
        6148914691236517205,
        17768248446614328661,
        7652237512791978695,
        10679207262162398901,
        11775793721244512726,
        8946029940302164653,
        4836752526886871298,
        6851556326407803519,
        4920914883505671372,
        2108412058774050545,
        11226564708885533661,
        14782248937799897235,
        3628355826111158270,
        16652187963763892183,
        15371706386568957536,
        56015962,
    ];
    let len = 992;
    let p = 153;

    let bp = BalancedParens::new(words.clone(), len);
    let linear_result = find_close(&words, len, p);
    let bp_result = bp.find_close(p);

    // First, make sure we're testing an open position
    assert!(bp.is_open(p), "Position {p} should be open");

    // The results should match
    assert_eq!(
        bp_result, linear_result,
        "find_close({p}) mismatch: accelerated={bp_result:?}, linear={linear_result:?}"
    );
}

// ========================================================================
// Edge case tests for block boundaries and special cases
// ========================================================================

#[test]
fn test_single_pair() {
    // Simplest possible: "()" = 0b01
    let bp = BalancedParens::new(vec![0b01], 2);
    assert_eq!(bp.find_close(0), Some(1));
    assert_eq!(bp.find_open(1), Some(0));
    assert_eq!(bp.depth(0), Some(1));
    assert_eq!(bp.depth(1), Some(0));
    assert_eq!(bp.subtree_size(0), Some(0));
}

#[test]
fn test_find_close_at_word_boundary() {
    // Create a sequence where open is at bit 63 (end of word 0)
    // and close is at bit 64 (start of word 1)
    // Pattern: 63 opens, then open at 63, close at 64, then 63 closes
    // This tests the word boundary transition
    let words = vec![u64::MAX, 0u64]; // 64 opens, 64 closes
    let len = 128;
    let bp = BalancedParens::new(words.clone(), len);

    // Open at position 63 should match close at position 64
    assert_eq!(bp.find_close(63), Some(64));
    assert_eq!(find_close(&words, len, 63), Some(64));

    // Open at position 0 should match close at position 127
    assert_eq!(bp.find_close(0), Some(127));
}

#[test]
fn test_find_close_spanning_multiple_words() {
    // 128 opens followed by 128 closes (4 words total)
    let words = vec![u64::MAX, u64::MAX, 0u64, 0u64];
    let len = 256;
    let bp = BalancedParens::new(words.clone(), len);

    // First open matches last close
    assert_eq!(bp.find_close(0), Some(255));
    assert_eq!(find_close(&words, len, 0), Some(255));

    // Open at 127 matches close at 128
    assert_eq!(bp.find_close(127), Some(128));
    assert_eq!(find_close(&words, len, 127), Some(128));
}

#[test]
fn test_find_close_l1_boundary() {
    // L1 boundary is at 32 words = 2048 bits
    // Create: 2048 opens followed by 2048 closes
    let num_opens = 32; // words
    let mut words = vec![u64::MAX; num_opens]; // 32 words of opens
    words.extend(core::iter::repeat_n(0u64, num_opens)); // 32 words of closes
    let len = 64 * 64; // 4096 bits
    let bp = BalancedParens::new(words.clone(), len);

    // Open at position 0 should match close at position 4095
    assert_eq!(bp.find_close(0), Some(4095));
    assert_eq!(find_close(&words, len, 0), Some(4095));

    // Open at position 2047 (last open) matches close at 2048 (first close)
    assert_eq!(bp.find_close(2047), Some(2048));
    assert_eq!(find_close(&words, len, 2047), Some(2048));

    // Test some positions near L1 boundary (2048 bits)
    for p in [2040, 2044, 2046, 2047] {
        let bp_result = bp.find_close(p);
        let linear_result = find_close(&words, len, p);
        assert_eq!(
            bp_result, linear_result,
            "L1 boundary: find_close({p}) mismatch"
        );
    }
}

#[test]
fn test_find_close_across_l1_boundary() {
    // Test where open is before L1 boundary and close is after
    // Create pattern: many opens, then balanced pairs around boundary
    // 31 words of opens (1984 bits), then "()" pairs, then closes

    // Simple version: open at bit 2000, close somewhere after L1 boundary
    let mut words = vec![u64::MAX; 64]; // Start with all opens
    let len = 64 * 64;

    // Turn some bits into closes to create a match across L1 boundary
    // Position 2048 is the L1 boundary (word 32, bit 0)
    // Put a close there to match an open before the boundary
    words[32] = 0; // Word 32 = all closes

    let bp = BalancedParens::new(words.clone(), len);

    // Open at 2047 (word 31, bit 63) should match close at 2048 (word 32, bit 0)
    assert_eq!(bp.find_close(2047), Some(2048));
    assert_eq!(find_close(&words, len, 2047), Some(2048));
}

#[test]
fn test_partial_last_word() {
    // Test with len not a multiple of 64
    // "(())" but len = 4 (only 4 valid bits)
    let bp = BalancedParens::new(vec![0b0011u64], 4);
    assert_eq!(bp.find_close(0), Some(3));
    assert_eq!(bp.find_close(1), Some(2));

    // Larger partial word test: 100 bits (1 full word + 36 bits)
    // Pattern: 50 opens followed by 50 closes
    // For 50 opens then 50 closes:
    // Word 0: bits 0-49 = opens (1), bits 50-63 = closes (0)
    // Word 1: bits 0-35 = closes (0), bits 36-63 = invalid
    let word0 = (1u64 << 50) - 1; // bits 0-49 are 1
    let word1 = 0u64; // all closes
    let words = vec![word0, word1];
    let len = 100;
    let bp = BalancedParens::new(words.clone(), len);

    // Open at 0 matches close at 99
    assert_eq!(bp.find_close(0), Some(99));
    assert_eq!(find_close(&words, len, 0), Some(99));

    // Open at 49 matches close at 50
    assert_eq!(bp.find_close(49), Some(50));
    assert_eq!(find_close(&words, len, 49), Some(50));
}

#[test]
fn test_deeply_nested() {
    // Create very deep nesting: (((((...))))) with 32 levels
    // 32 opens followed by 32 closes = 64 bits = 1 word
    let word = (1u64 << 32) - 1; // bits 0-31 are opens
    let bp = BalancedParens::new(vec![word], 64);

    // Open at 0 matches close at 63
    assert_eq!(bp.find_close(0), Some(63));

    // Open at 31 (innermost) matches close at 32
    assert_eq!(bp.find_close(31), Some(32));

    // Test depths
    assert_eq!(bp.depth(0), Some(1));
    assert_eq!(bp.depth(31), Some(32));
    assert_eq!(bp.depth(32), Some(31)); // After first close
}

#[test]
fn test_alternating_pairs() {
    // ()()()()... - sequential pairs
    // Pattern: 0b01 repeated = 0x5555555555555555
    let word = 0x5555555555555555u64;
    let bp = BalancedParens::new(vec![word], 64);

    // Each open at even position matches close at odd position
    for i in 0..32 {
        let open = i * 2;
        let close = i * 2 + 1;
        assert_eq!(bp.find_close(open), Some(close));
        assert_eq!(bp.find_open(close), Some(open));
    }
}

#[test]
fn test_out_of_bounds() {
    let bp = BalancedParens::new(vec![0b01u64], 2);

    // Out of bounds positions should return None
    assert_eq!(bp.find_close(2), None);
    assert_eq!(bp.find_close(100), None);
    assert_eq!(bp.find_open(2), None);
    assert_eq!(bp.find_open(100), None);
    assert_eq!(bp.depth(2), None);
    assert_eq!(bp.depth(100), None);
    assert_eq!(bp.subtree_size(2), None);
}

#[test]
fn test_empty() {
    let bp = BalancedParens::new(vec![], 0);
    assert!(bp.is_empty());
    assert_eq!(bp.len(), 0);
    assert_eq!(bp.find_close(0), None);
    assert_eq!(bp.find_open(0), None);
}

#[test]
fn test_unbalanced_sequence() {
    // "((" = 0b11 - two opens, no closes
    // This is an invalid BP sequence, but the functions should handle it gracefully
    let words = vec![0b11u64];
    let bp = BalancedParens::new(words.clone(), 2);

    // find_close should return None for unmatched opens
    assert_eq!(bp.find_close(0), None);
    assert_eq!(bp.find_close(1), None);
    assert_eq!(find_close(&words, 2, 0), None);
}

#[test]
fn test_all_closes() {
    // "))" = 0b00 - two closes, no opens
    let words = vec![0u64];
    let bp = BalancedParens::new(words.clone(), 2);

    // find_close on close positions should return None
    assert_eq!(bp.find_close(0), None);
    assert_eq!(bp.find_close(1), None);
}

#[test]
fn test_find_close_near_end() {
    // Test find_close where match is near the end of the bit vector
    // "(())" but the close at position 3 is near len
    let bp = BalancedParens::new(vec![0b0011u64], 4);
    assert_eq!(bp.find_close(0), Some(3));

    // Larger test: open near the beginning, close at the very end
    let words = vec![u64::MAX, 0u64];
    let len = 128;
    let bp = BalancedParens::new(words.clone(), len);
    assert_eq!(bp.find_close(0), Some(127));
}

#[test]
fn test_index_structure_correctness() {
    // Verify the L0/L1/L2 indices are computed correctly for multi-word BP
    // (single-word BP `len <= 64` skips directory allocations intentionally).
    let words = vec![0x5555_5555_5555_5555u64, 0b001011u64]; // 32x"()" + "(()())"
    let bp = BalancedParens::new(words, 70);

    // Word 0: alternating ()()..., min is 0, total excess is 0
    assert_eq!(bp.l0_min_excess[0], 0);
    assert_eq!(bp.l0_word_excess[0], 0);

    // Word 1 ("(()())" - 6 valid bits): excess 1, 2, 1, 2, 1, 0 -> min 0, total 0
    assert_eq!(bp.l0_min_excess[1], 0);
    assert_eq!(bp.l0_word_excess[1], 0);
}

#[test]
fn test_word_min_excess_full_word() {
    // Test word_min_excess with full 64-bit patterns

    // All opens: excess goes 1,2,3,...,64, min=0
    let (min, total) = word_min_excess(u64::MAX, 64);
    assert_eq!(min, 0);
    assert_eq!(total, 64);

    // All closes: excess goes -1,-2,...,-64, min=-64
    let (min, total) = word_min_excess(0, 64);
    assert_eq!(min, -64);
    assert_eq!(total, -64);

    // Alternating ()()()...: min=0, total=0
    let (min, total) = word_min_excess(0x5555555555555555, 64);
    assert_eq!(min, 0);
    assert_eq!(total, 0);

    // Alternating )()()(... (starting with close): min=-1, total=0
    let (min, total) = word_min_excess(0xAAAAAAAAAAAAAAAAu64, 64);
    assert_eq!(min, -1);
    assert_eq!(total, 0);
}

#[test]
fn test_l1_index_construction() {
    // Test that L1 indices are built correctly
    // Create exactly 32 words to have one full L1 block
    let words = vec![0x5555555555555555u64; 32]; // ()()()... - balanced
    let len = 32 * 64;
    let bp = BalancedParens::new(words, len);

    // Should have exactly 1 L1 block
    assert_eq!(bp.l1_min_excess.len(), 1);
    assert_eq!(bp.l1_block_excess.len(), 1);

    // L1 should also show balanced (block_excess = 0)
    assert_eq!(bp.l1_block_excess[0], 0);
}

#[test]
fn test_multiple_l1_blocks() {
    // Create 64 words = 2 L1 blocks
    // First L1 block: 32 words of opens (positive excess)
    let mut words = vec![u64::MAX; 32];
    // Second L1 block: 32 words of closes (negative excess)
    words.extend(core::iter::repeat_n(0u64, 32));
    let len = 64 * 64;
    let bp = BalancedParens::new(words.clone(), len);

    // Should have 2 L1 blocks
    assert_eq!(bp.l1_min_excess.len(), 2);

    // First L1 block: all opens, min_excess = 0, block_excess = 32*64 = 2048
    assert_eq!(bp.l1_min_excess[0], 0);
    assert_eq!(bp.l1_block_excess[0], 2048);

    // Second L1 block: all closes, min_excess = -2048, block_excess = -2048
    assert_eq!(bp.l1_min_excess[1], -2048);
    assert_eq!(bp.l1_block_excess[1], -2048);

    // Test find_close across L1 boundary
    assert_eq!(bp.find_close(2047), Some(2048));
    assert_eq!(find_close(&words, len, 2047), Some(2048));
}

#[test]
fn test_find_close_immediate_match() {
    // Test cases where match is immediately after the open
    // "()" repeated
    let word = 0x5555555555555555u64;
    let bp = BalancedParens::new(vec![word], 64);

    for i in 0..32 {
        assert_eq!(bp.find_close(i * 2), Some(i * 2 + 1));
    }
}

#[test]
fn test_find_close_leaf_fast_path_respects_len_3140() {
    // An open in the last position has no close, even when the word's
    // padding past `len` holds a 0 where the close would be.
    let bp = BalancedParens::new(vec![0b1u64], 1);
    assert_eq!(bp.find_close(0), None);
    let bp = BalancedParens::new(vec![u64::MAX], 64);
    assert_eq!(bp.find_close(63), None);

    // `len` past the stored words: a truncated `[` x 64 builds one word
    // of opens with `len` 128. The leaf probe at bit 64 has no word to
    // read, and must answer `None` as the state machine does, not panic.
    let bp = BalancedParens::new(vec![u64::MAX], 128);
    assert_eq!(bp.find_close(63), None);
    assert_eq!(bp.next_sibling(63), None);
    // The JSON index no longer builds that shape (#7482): it stores the
    // closes a truncated document lacks as zero words, so `[` x 64 closes
    // its innermost open at bit 64 and the outermost at the end, as `[` x
    // 10 already did from the padding of its one word.
    let index = crate::json::JsonIndex::build(&[b'['; 64]);
    assert_eq!(index.bp().words().len(), 2);
    assert_eq!(index.bp().find_close(63), Some(64));
    assert_eq!(index.bp().find_close(0), Some(127));
    let index = crate::json::JsonIndex::build(&[b'['; 10]);
    assert_eq!(index.bp().find_close(9), Some(10));
    assert_eq!(index.bp().find_close(0), Some(19));

    // Leaves and nested nodes mixed over 286 bits (five words), every
    // open checked against the linear scan: "(" + "()((" x 47 +
    // "))" x 47 + "()" + ")".
    let mut bits = vec![true];
    for _ in 0..47 {
        bits.extend([true, false, true, true]);
    }
    for _ in 0..47 {
        bits.extend([false, false]);
    }
    bits.extend([true, false, false]);
    let (words, len) = pack_bits(&bits);
    let bp = BalancedParens::new(words.clone(), len);
    for p in (0..len).filter(|&p| bits[p]) {
        assert_eq!(bp.find_close(p), find_close(&words, len, p), "open at {p}");
    }
}

#[test]
fn test_find_close_non_leaf_match_at_l1_block_start_3140() {
    // The leaf fast path answers the 2047 -> 2048 queries the older
    // L1-boundary tests make, so pin the state machine's own transition
    // with a non-leaf: opens at 0..=2046, then closes. 2045 encloses
    // the leaf at 2046 and closes at 2048, bit 0 of the second L1
    // block, reached through FromL1 with excess 1.
    let mut bits = vec![true; 2047];
    bits.extend(vec![false; 2047]);
    let (words, len) = pack_bits(&bits);
    let bp = BalancedParens::new(words.clone(), len);
    assert_eq!(bp.find_close(2045), Some(2048));
    assert_eq!(find_close(&words, len, 2045), Some(2048));
    assert_eq!(bp.find_close(2046), Some(2047));
    assert_eq!(bp.find_close(0), Some(len - 1));
}

/// `find_close` against the linear scan for every open in `bits`.
fn assert_find_close_matches_linear(bits: &[bool], what: &str) {
    let (words, len) = pack_bits(bits);
    let bp = BalancedParens::new(words.clone(), len);
    for p in (0..len).filter(|&p| bits[p]) {
        assert_eq!(
            bp.find_close(p),
            find_close(&words, len, p),
            "{what}: open at {p}"
        );
    }
}

#[test]
fn test_find_close_same_word_non_leaf_matches_linear_3344() {
    // A YAML block-sequence scalar item is `1100` ("(" "(" ")" ")"). Place
    // it at every offset in a word, including the ones whose window
    // straddles a word boundary, with padding that is all closes (the
    // close past the item cannot be mistaken for the item's own) and all
    // opens (the close is far away).
    for offset in 0..200usize {
        for filler in [false, true] {
            let mut bits = vec![filler; offset];
            bits.extend([true, true, false, false]);
            bits.extend(vec![!filler; 70]);
            assert_find_close_matches_linear(&bits, &format!("1100 at {offset}"));
        }
    }
}

#[test]
fn test_find_close_every_short_sequence_matches_linear_3344() {
    // Every bit string up to 14 bits, each followed by a closing run so
    // the unmatched ones balance, and shifted across a word boundary.
    for n in 1..=14usize {
        for pattern in 0u32..(1 << n) {
            for shift in [0usize, 59, 61, 62, 63] {
                let mut bits = vec![false; shift];
                bits.extend((0..n).map(|i| (pattern >> i) & 1 == 1));
                bits.extend(vec![false; n]);
                assert_find_close_matches_linear(&bits, &format!("{pattern:#b}/{n}@{shift}"));
            }
        }
    }
}

#[test]
fn test_find_close_start_word_boundaries_3344() {
    // Close in the last bit of the starting word, first bit of the next,
    // and nowhere in the starting word (excess carried into the machine).
    for gap in 60..70usize {
        let mut bits = vec![true; gap];
        bits.extend(vec![false; gap]);
        assert_find_close_matches_linear(&bits, &format!("nest {gap}"));
    }

    // A close past `len` in the padding of the last word is not a match.
    let bp = BalancedParens::new(vec![0b0111u64], 3);
    assert_eq!(bp.find_close(0), None);
    assert_eq!(bp.find_close(1), None);
    let bp = BalancedParens::new(vec![0b0111u64], 4);
    assert_eq!(bp.find_close(1), None);
    assert_eq!(bp.find_close(2), Some(3));
    let bp = BalancedParens::new(vec![0b0011u64], 4);
    assert_eq!(bp.find_close(0), Some(3));

    // Truncated: `len` past the stored words, non-leaf start.
    let bp = BalancedParens::new(vec![u64::MAX], 128);
    assert_eq!(bp.find_close(62), None);
    assert_eq!(bp.find_close(10), None);
}

#[test]
fn test_find_close_start_word_excess_carries_across_blocks_3344() {
    // A non-leaf open mid-word whose close is thousands of bits away:
    // the start word's leftover excess is handed to the machine and must
    // survive the L0, L1 and L2 skips. `depth` opens, then a mix of
    // leaves, then `depth` closes; every open is checked against the
    // linear scan, at several alignments of the first open.
    for lead in [0usize, 1, 31, 62, 63] {
        for depth in [3usize, 70, 600, 2100, 40_000] {
            let mut bits = vec![false; lead];
            bits.extend(vec![true; depth]);
            for _ in 0..(depth / 2) {
                bits.extend([true, false]);
            }
            bits.extend(vec![false; depth]);
            let (words, len) = pack_bits(&bits);
            let bp = BalancedParens::new(words.clone(), len);
            // Spot-check the opens near the start (their closes are the
            // far ones) and a stride of the rest.
            let opens: Vec<usize> = (0..len).filter(|&p| bits[p]).collect();
            for &p in opens.iter().take(130).chain(opens.iter().step_by(97)) {
                assert_eq!(
                    bp.find_close(p),
                    find_close(&words, len, p),
                    "lead {lead} depth {depth} open at {p}"
                );
            }
        }
    }
}

fn pack_bits(bits: &[bool]) -> (Vec<u64>, usize) {
    let mut words = vec![0u64; bits.len().div_ceil(64)];
    for (i, &b) in bits.iter().enumerate() {
        if b {
            words[i / 64] |= 1 << (i % 64);
        }
    }
    (words, bits.len())
}

/// A deterministic balanced sequence of about `target` bits whose depth
/// stays near `bias_depth`: shallow ones are wide (many siblings per
/// parent), deep ones are chains.
fn balanced_bits(seed: u64, target: usize, bias_depth: usize) -> Vec<bool> {
    let mut state = seed | 1;
    let mut next = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };
    let mut bits = Vec::with_capacity(target + bias_depth + 8);
    let mut depth = 0usize;
    while bits.len() < target {
        let want_open = match depth {
            0 => true,
            d if d < bias_depth => next() % 4 != 0,
            _ => next() % 4 == 0,
        };
        bits.push(want_open);
        if want_open {
            depth += 1;
        } else {
            depth -= 1;
        }
    }
    bits.extend(core::iter::repeat_n(false, depth));
    bits
}

/// `enclose` against the linear backward scan for the opens of `bits`
/// `stride` apart (every open when `stride` is 1).
fn assert_enclose_matches_linear(bits: &[bool], stride: usize, what: &str) {
    let (words, len) = pack_bits(bits);
    let bp = BalancedParens::new(words.clone(), len);
    for p in (0..len).filter(|&p| bits[p]).step_by(stride) {
        assert_eq!(
            bp.enclose(p),
            enclose(&words, len, p),
            "{what}: open at {p}"
        );
    }
}

/// #4102: the indexed `enclose` skips whole L0/L1/L2 blocks, so it is
/// checked against the word-at-a-time scan on sequences that cross many of
/// each: wide, deep and mixed, every open of the short ones and a sample of
/// the 600k-bit ones (nine L2 blocks).
#[test]
fn test_enclose_indexed_matches_linear_4102() {
    for (seed, target, depth) in [
        (1, 70, 2),
        (2, 500, 3),
        (3, 5_000, 2),
        (4, 5_000, 40),
        (5, 5_000, 400),
        (6, 20_000, 1),
    ] {
        assert_enclose_matches_linear(
            &balanced_bits(seed, target, depth),
            1,
            &format!("seed {seed}, {target} bits, depth {depth}"),
        );
    }
    for (seed, depth) in [(11, 1), (12, 3), (13, 60), (14, 3_000)] {
        assert_enclose_matches_linear(
            &balanced_bits(seed, 600_000, depth),
            37,
            &format!("seed {seed}, 600000 bits, depth {depth}"),
        );
    }
}

/// A wide mapping's members (`(()())` repeated under one root): the parent of
/// each is the root, however many words away, and a member's own children
/// find it in the same word.
#[test]
fn test_enclose_of_a_wide_container_member_is_the_root_4102() {
    let members = 100_000;
    let mut bits = vec![true];
    for _ in 0..members {
        bits.extend([true, true, false, true, false, false]);
    }
    bits.push(false);
    let (words, len) = pack_bits(&bits);
    let bp = BalancedParens::new(words, len);
    for k in [0, 1, 2, 10, 999, 1_000, 12_345, 99_999] {
        let member = 1 + 6 * k;
        assert_eq!(bp.enclose(member), Some(0), "member {k}");
        assert_eq!(bp.enclose(member + 1), Some(member), "child of member {k}");
        assert_eq!(bp.enclose(member + 3), Some(member), "second child of {k}");
    }
    assert_eq!(bp.enclose(0), None);
}

#[test]
fn test_sibling_chain() {
    // "()()()..." - chain of siblings
    let word = 0x5555555555555555u64;
    let bp = BalancedParens::new(vec![word], 64);

    // Each pair is a sibling of the next
    for i in 0..31 {
        let pos = i * 2;
        assert_eq!(bp.next_sibling(pos), Some(pos + 2));
    }
    // Last sibling has no next
    assert_eq!(bp.next_sibling(62), None);
}

#[test]
fn test_no_first_child_for_leaf() {
    // "()" - leaf node has no first child
    let bp = BalancedParens::new(vec![0b01u64], 2);
    assert_eq!(bp.first_child(0), None);
}

#[test]
fn test_first_child_exists() {
    // "(())" - root has first child
    let bp = BalancedParens::new(vec![0b0011u64], 4);
    assert_eq!(bp.first_child(0), Some(1));
    assert_eq!(bp.first_child(1), None); // inner leaf
}

// ========================================================================
// BalancedParens tests
// ========================================================================

#[test]
fn test_v2_rank1_simple() {
    // "(()())" = 0b001011 - bits: 1 1 0 1 0 0
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    // rank1(p) = count of 1s in [0, p)
    assert_eq!(bp.rank1(0), 0); // no bits before 0
    assert_eq!(bp.rank1(1), 1); // bit 0 is 1
    assert_eq!(bp.rank1(2), 2); // bits 0,1 are 1
    assert_eq!(bp.rank1(3), 2); // bit 2 is 0
    assert_eq!(bp.rank1(4), 3); // bit 3 is 1
    assert_eq!(bp.rank1(5), 3); // bit 4 is 0
    assert_eq!(bp.rank1(6), 3); // bit 5 is 0
}

#[test]
fn test_v2_rank1_matches_v1() {
    // Compare V1 and V2 rank1 on various patterns
    // Note: V1 has an edge case bug at p==len when len is word-aligned,
    // so we test up to len-1 for those cases
    let patterns: &[(Vec<u64>, usize)] = &[
        (vec![0b001011u64], 6),
        (vec![0b0011u64], 4),
        (vec![0x5555555555555555u64], 64), // alternating "()()()"
        (vec![u64::MAX, 0], 128),          // all opens then all closes
    ];

    for (words, len) in patterns {
        let v1 = BalancedParens::new(words.clone(), *len);
        let v2 = BalancedParens::new(words.clone(), *len);

        // Test positions 0 to len-1 (avoiding V1 edge case bug at p==len)
        for p in 0..*len {
            assert_eq!(
                v1.rank1(p),
                v2.rank1(p),
                "rank1({p}) mismatch for pattern {words:?}"
            );
        }
    }
}

#[test]
fn test_v2_find_close_matches_v1() {
    // Compare V1 and V2 find_close on various patterns
    let patterns: &[(Vec<u64>, usize)] = &[
        (vec![0b001011u64], 6),
        (vec![0b0011u64], 4),
        (vec![0x5555555555555555u64], 64),
    ];

    for (words, len) in patterns {
        let v1 = BalancedParens::new(words.clone(), *len);
        let v2 = BalancedParens::new(words.clone(), *len);

        for p in 0..*len {
            if v1.is_open(p) {
                assert_eq!(
                    v1.find_close(p),
                    v2.find_close(p),
                    "find_close({p}) mismatch for pattern {words:?}"
                );
            }
        }
    }
}

#[test]
fn test_v2_excess() {
    // "(()())" = 0b001011
    let bp = BalancedParens::new(vec![0b001011u64], 6);

    // excess(p) = opens - closes in [0, p]
    assert_eq!(bp.excess(0), 1); // 1 open
    assert_eq!(bp.excess(1), 2); // 2 opens
    assert_eq!(bp.excess(2), 1); // 2 opens, 1 close
    assert_eq!(bp.excess(3), 2); // 3 opens, 1 close
    assert_eq!(bp.excess(4), 1); // 3 opens, 2 closes
    assert_eq!(bp.excess(5), 0); // 3 opens, 3 closes
}

#[test]
fn test_v2_large_bitvector() {
    // Test with multiple 512-bit blocks to verify the rank directory
    // 64 words = 8 blocks of 8 words each
    let mut words = Vec::with_capacity(64);

    // First 32 words: all opens (1s)
    words.extend(core::iter::repeat_n(u64::MAX, 32));
    // Next 32 words: all closes (0s)
    words.extend(core::iter::repeat_n(0u64, 32));

    let len = 64 * 64; // 4096 bits
    let v1 = BalancedParens::new(words.clone(), len);
    let v2 = BalancedParens::new(words, len);

    // Test rank1 at various positions
    let test_positions = [0, 1, 63, 64, 512, 1024, 2048, 2049, 4095, 4096];
    for &p in &test_positions {
        assert_eq!(
            v1.rank1(p),
            v2.rank1(p),
            "rank1({p}) mismatch on large bitvector"
        );
    }

    // Test find_close
    assert_eq!(v1.find_close(0), v2.find_close(0));
    assert_eq!(v1.find_close(2047), v2.find_close(2047));
}

#[test]
fn test_enclose_word_boundary_with_zero_excess() {
    // Regression test for a bug where enclose() would skip words when the
    // word's total excess was 0 (equal opens and closes), even though the
    // enclosing parent was within that word.
    //
    // The bug was in the condition:
    //   if excess + word_excess >= 1  // WRONG: checks final excess
    // Fixed to:
    //   if excess + max_excess_in_word >= 1  // CORRECT: checks max during scan
    //
    // To trigger the bug, we need:
    // 1. Position p in word N where we call enclose(p)
    // 2. When scanning backwards from p, the partial scan of word N gives excess = 0
    // 3. Word N-1 has word_excess = 0 but contains the enclosing parent
    //
    // This means the buggy code checks: 0 + 0 >= 1 = false, and SKIPS word N-1

    let mut words = vec![0u64; 4];

    // Word 0: Root structure
    words[0] = 0x0000_0000_0000_0001; // Just bit 0 is open (root)

    // Word 1: Use ")(" pattern = 0xAAAA... (close at even bits, open at odd bits)
    // This has word_excess = 0 but when scanning backwards from bit 63:
    //   bit 63: 1 (open) -> excess = +1 -> FOUND!
    // So max_excess_backward = 1
    words[1] = 0xAAAA_AAAA_AAAA_AAAA;

    // Word 2: ALSO use ")(" pattern
    // When scanning this word in the FULL word loop, max_excess = 1 but word_excess = 0
    words[2] = 0xAAAA_AAAA_AAAA_AAAA;

    // Word 3: Open at bit 2 with balanced prefix (bits 0,1 = open,close = "()")
    // Pattern: bit 0 = 1 (open), bit 1 = 0 (close), bit 2 = 1 (open) = 0b101 = 0x5
    // When we call enclose(194) (word 3 bit 2):
    // - Partial word 3 scan: bits 1, 0 = close, open -> excess = -1 + 1 = 0
    // - Now we check word 2 (the FULL word loop)
    // - Word 2 has word_excess = 0
    // - Buggy code: 0 + 0 >= 1 is FALSE -> SKIP word 2 (BUG!)
    // - Fixed code: 0 + 1 >= 1 is TRUE -> scan word 2, find parent at bit 63
    words[3] = 0x0000_0000_0000_0005; // Open at bit 0, close at bit 1, open at bit 2

    let len = 256; // 4 words
    let parent = enclose(&words, len, 194);

    assert_eq!(
        parent,
        Some(191), // Word 2 bit 63
        "enclose(194) should find parent at position 191 (word 2 bit 63). \
             With the buggy code that checked word_excess instead of max_excess, \
             word 2 would be skipped because word_excess=0, returning wrong parent."
    );

    // Verify the conditions for the bug:
    let word2_popcount = words[2].count_ones();
    assert_eq!(word2_popcount, 32, "Word 2 should have exactly 32 ones");

    let word2_excess = 2 * word2_popcount as i32 - 64;
    assert_eq!(
        word2_excess, 0,
        "Word 2 excess should be 0 (this is what triggered the bug)"
    );
}

// ========================================================================
// SSE4.1 vs Scalar Equivalence Tests
// ========================================================================

/// Test that SSE4.1 L1 index building produces identical results to scalar.
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_matches_scalar_simple() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // Simple case: 32 words (exactly 1 L1 block)
    let words: Vec<u64> = (0..32).map(|_| 0x5555555555555555u64).collect();
    let (l0_min, l0_excess) = build_l0_index(&words, 32 * 64, 32);
    let num_l1 = 1;

    let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

    assert_eq!(
        scalar_min, sse41_min,
        "L1 min_excess mismatch: scalar={scalar_min:?}, sse41={sse41_min:?}"
    );
    assert_eq!(
        scalar_excess, sse41_excess,
        "L1 block_excess mismatch: scalar={scalar_excess:?}, sse41={sse41_excess:?}"
    );
}

/// Test SSE4.1 L1 with multiple blocks and partial blocks.
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_matches_scalar_multiple_blocks() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // 100 words = 3 L1 blocks (32 + 32 + 36) with partial last block
    let words: Vec<u64> = (0..100)
        .map(|i| if i % 2 == 0 { u64::MAX } else { 0 })
        .collect();
    let (l0_min, l0_excess) = build_l0_index(&words, 100 * 64, 100);
    let num_l1 = 100usize.div_ceil(FACTOR_L1);

    let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

    assert_eq!(
        scalar_min, sse41_min,
        "L1 min_excess mismatch for {num_l1} blocks"
    );
    assert_eq!(
        scalar_excess, sse41_excess,
        "L1 block_excess mismatch for {num_l1} blocks"
    );
}

/// Test SSE4.1 L1 with negative excess values (all closes).
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_matches_scalar_negative_excess() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // All closes = all zeros, so each word has excess -64
    let words: Vec<u64> = vec![0u64; 64];
    let (l0_min, l0_excess) = build_l0_index(&words, 64 * 64, 64);
    let num_l1 = 64usize.div_ceil(FACTOR_L1);

    let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

    assert_eq!(scalar_min, sse41_min);
    assert_eq!(scalar_excess, sse41_excess);

    // Verify expected values: each L1 block of 32 words should have
    // block_excess = 32 * (-64) = -2048
    assert_eq!(sse41_excess[0], -2048);
    assert_eq!(sse41_excess[1], -2048);
}

/// Test SSE4.1 L1 with mixed positive and negative excess.
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_matches_scalar_mixed_excess() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // Alternating pattern: opens then closes
    let mut words = Vec::new();
    // First 16 words: all opens
    words.extend(core::iter::repeat_n(u64::MAX, 16));
    // Next 16 words: all closes
    words.extend(core::iter::repeat_n(0u64, 16));
    // Repeat for second L1 block
    words.extend(core::iter::repeat_n(u64::MAX, 16));
    words.extend(core::iter::repeat_n(0u64, 16));

    let (l0_min, l0_excess) = build_l0_index(&words, 64 * 64, 64);
    let num_l1 = 64usize.div_ceil(FACTOR_L1);

    let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

    assert_eq!(scalar_min, sse41_min);
    assert_eq!(scalar_excess, sse41_excess);
}

/// Test SSE4.1 L2 index building produces identical results to scalar.
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l2_matches_scalar() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // Create enough L1 blocks to need L2 index (32+ L1 blocks)
    // 32 L1 blocks * 32 words = 1024 words
    let words: Vec<u64> = (0..1024)
        .map(|i| {
            if i % 3 == 0 {
                u64::MAX
            } else {
                0x5555555555555555
            }
        })
        .collect();
    let (l0_min, l0_excess) = build_l0_index(&words, 1024 * 64, 1024);
    let num_l1 = 1024usize.div_ceil(FACTOR_L1);
    let num_l2 = num_l1.div_ceil(FACTOR_L2);

    // Build L1 first (using scalar for consistency)
    let (l1_min, l1_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);

    let (scalar_min, scalar_excess) = build_l2_index_scalar(&l1_min, &l1_excess, num_l2);
    let (sse41_min, sse41_excess) = build_l2_index_sse41(&l1_min, &l1_excess, num_l2);

    assert_eq!(
        scalar_min, sse41_min,
        "L2 min_excess mismatch: scalar={scalar_min:?}, sse41={sse41_min:?}"
    );
    assert_eq!(
        scalar_excess, sse41_excess,
        "L2 block_excess mismatch: scalar={scalar_excess:?}, sse41={sse41_excess:?}"
    );
}

/// Words whose L2 excess exceeds i16::MAX: one full L2 block of opens
/// (excess +65536) followed by one full L2 block of closes (#188).
#[cfg(all(feature = "simd", any(target_arch = "x86_64", target_arch = "aarch64")))]
fn beyond_i16_l2_words() -> Vec<u64> {
    let mut words = vec![u64::MAX; 1024];
    words.extend(vec![0u64; 1024]);
    words
}

#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l2_matches_scalar_beyond_i16() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    let words = beyond_i16_l2_words();
    let num_words = words.len();
    let (l0_min, l0_excess) = build_l0_index(&words, num_words * 64, num_words);
    let num_l1 = num_words.div_ceil(FACTOR_L1);
    let num_l2 = num_l1.div_ceil(FACTOR_L2);

    let (l1_min, l1_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (scalar_min, scalar_excess) = build_l2_index_scalar(&l1_min, &l1_excess, num_l2);
    let (sse41_min, sse41_excess) = build_l2_index_sse41(&l1_min, &l1_excess, num_l2);

    // Verify actual values beyond the i16 range, not just SIMD/scalar agreement
    assert_eq!(scalar_excess[0], 65536);
    assert_eq!(scalar_excess[1], -65536);
    assert_eq!(scalar_min[1], -65536);
    assert_eq!(scalar_min, sse41_min);
    assert_eq!(scalar_excess, sse41_excess);
}

#[test]
#[cfg(all(feature = "simd", target_arch = "aarch64"))]
fn test_neon_l2_matches_scalar_beyond_i16() {
    let words = beyond_i16_l2_words();
    let num_words = words.len();
    let (l0_min, l0_excess) = build_l0_index(&words, num_words * 64, num_words);
    let num_l1 = num_words.div_ceil(FACTOR_L1);
    let num_l2 = num_l1.div_ceil(FACTOR_L2);

    let (l1_min, l1_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (neon_l1_min, neon_l1_excess) = build_l1_index_neon(&l0_min, &l0_excess, num_l1);
    assert_eq!(l1_min, neon_l1_min);
    assert_eq!(l1_excess, neon_l1_excess);
    let (scalar_min, scalar_excess) = build_l2_index_scalar(&l1_min, &l1_excess, num_l2);
    let (neon_min, neon_excess) = build_l2_index_neon(&l1_min, &l1_excess, num_l2);

    // Verify actual values beyond the i16 range, not just SIMD/scalar agreement
    assert_eq!(scalar_excess[0], 65536);
    assert_eq!(scalar_excess[1], -65536);
    assert_eq!(scalar_min[1], -65536);
    assert_eq!(scalar_min, neon_min);
    assert_eq!(scalar_excess, neon_excess);
}

/// Single-word BP sequences (`len <= 64`) skip allocating all 8 directory
/// vectors while answering every query identically (including `WithCsPoppy`).
#[test]
fn test_single_word_bp_zero_directory_allocs_and_queries() {
    // 64-bit balanced tree: 32 pairs, nested and flat mix.
    let word = 0x5555_5555_00FF_00FFu64;
    for len in [2usize, 16, 32, 63, 64] {
        let masked = if len == 64 {
            word
        } else {
            word & ((1u64 << len) - 1)
        };
        let plain = BalancedParens::new(vec![masked], len);
        assert_eq!(plain.index_heap_size(), 0);
        assert_eq!(plain.total_ones(), masked.count_ones() as usize);
        let cspoppy = BalancedParens::new_with_cspoppy(vec![masked], len);
        assert_eq!(cspoppy.total_ones(), plain.total_ones());

        for p in 0..=len + 2 {
            assert_eq!(plain.rank1(p), plain.rank1_slow(p), "len={len} p={p}");
            assert_eq!(cspoppy.rank1(p), plain.rank1(p), "len={len} p={p}");
            assert_eq!(
                plain.find_close(p),
                find_close(&[masked], len, p),
                "find_close len={len} p={p}"
            );
            assert_eq!(
                plain.enclose(p),
                enclose(&[masked], len, p),
                "enclose len={len} p={p}"
            );
        }
        for k in 0..=plain.total_ones() + 1 {
            let expected = if k < plain.total_ones() {
                Some(select_in_word(masked, k as u32) as usize)
            } else {
                None
            };
            assert_eq!(cspoppy.select1(k), expected, "select1 len={len} k={k}");
        }
    }
}

/// Test that full BalancedParens construction with SSE4.1 produces correct results.
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_full_construction_correctness() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // Large balanced sequence spanning multiple L1/L2 blocks
    let mut words = Vec::new();
    // Opens for first half
    words.extend(core::iter::repeat_n(u64::MAX, 64));
    // Closes for second half
    words.extend(core::iter::repeat_n(0u64, 64));
    let len = 128 * 64;

    let bp = BalancedParens::new(words.clone(), len);

    // Test find_close on various positions
    for i in 0..64 * 64 {
        if let Some(close) = bp.find_close(i) {
            // The matching close should be at the mirror position
            let expected = len - 1 - i;
            assert_eq!(
                close, expected,
                "find_close({i}) = {close}, expected {expected}"
            );
        }
    }
}

/// Test SSE4.1 L1 with edge case: exactly 8 words (one SIMD iteration).
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_single_simd_iteration() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // Exactly 8 words, so one SIMD iteration with no scalar tail
    let words: Vec<u64> = vec![
        u64::MAX,           // +64
        0,                  // -64
        0x5555555555555555, // 0
        0xAAAAAAAAAAAAAAAA, // 0
        u64::MAX,           // +64
        u64::MAX,           // +64
        0,                  // -64
        0,                  // -64
    ];
    let (l0_min, l0_excess) = build_l0_index(&words, 8 * 64, 8);
    let num_l1 = 1;

    let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

    assert_eq!(scalar_min, sse41_min);
    assert_eq!(scalar_excess, sse41_excess);
}

/// Test SSE4.1 L1 with non-aligned block sizes (exercises scalar tail).
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_with_scalar_tail() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // 37 words = 1 L1 block with 32 words + 5 words in second block
    // First block: 32 words = 4 SIMD iterations
    // Second block: 5 words = no SIMD iterations, all scalar
    let words: Vec<u64> = (0..37)
        .map(|i| if i % 2 == 0 { u64::MAX } else { 0 })
        .collect();
    let (l0_min, l0_excess) = build_l0_index(&words, 37 * 64, 37);
    let num_l1 = 37usize.div_ceil(FACTOR_L1);

    let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

    assert_eq!(scalar_min, sse41_min);
    assert_eq!(scalar_excess, sse41_excess);
}

/// Test SSE4.1 with extreme excess values near i16 limits.
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_extreme_excess_values() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // Create a sequence with very negative excess
    // 512 words of all closes = -32768 total excess
    let words: Vec<u64> = vec![0u64; 512];
    let (l0_min, l0_excess) = build_l0_index(&words, 512 * 64, 512);
    let num_l1 = 512usize.div_ceil(FACTOR_L1);

    let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
    let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

    assert_eq!(scalar_min, sse41_min);
    assert_eq!(scalar_excess, sse41_excess);
}

/// Fuzz-style test: random patterns should produce same results.
#[test]
#[cfg(all(feature = "simd", target_arch = "x86_64"))]
fn test_sse41_l1_random_patterns() {
    if !is_x86_feature_detected!("sse4.1") {
        println!("SSE4.1 not available, skipping test");
        return;
    }

    // Generate various patterns
    let patterns: Vec<Vec<u64>> = vec![
        // Pattern 1: all ones
        vec![u64::MAX; 100],
        // Pattern 2: all zeros
        vec![0u64; 100],
        // Pattern 3: alternating words
        (0..100)
            .map(|i| if i % 2 == 0 { u64::MAX } else { 0 })
            .collect(),
        // Pattern 4: mixed pattern based on index
        (0..100)
            .map(|i| {
                let shift = i % 64;
                (1u64 << shift).wrapping_sub(1)
            })
            .collect(),
        // Pattern 5: pseudo-random using xorshift
        {
            let mut state = 0xDEADBEEFu64;
            (0..100)
                .map(|_| {
                    state ^= state << 13;
                    state ^= state >> 7;
                    state ^= state << 17;
                    state
                })
                .collect()
        },
    ];

    for (pattern_idx, words) in patterns.iter().enumerate() {
        let (l0_min, l0_excess) = build_l0_index(words, words.len() * 64, words.len());
        let num_l1 = words.len().div_ceil(FACTOR_L1);

        let (scalar_min, scalar_excess) = build_l1_index_scalar(&l0_min, &l0_excess, num_l1);
        let (sse41_min, sse41_excess) = build_l1_index_sse41(&l0_min, &l0_excess, num_l1);

        assert_eq!(
            scalar_min, sse41_min,
            "L1 min_excess mismatch for pattern {pattern_idx}"
        );
        assert_eq!(
            scalar_excess, sse41_excess,
            "L1 block_excess mismatch for pattern {pattern_idx}"
        );
    }
}
