use super::*;

#[test]
fn test_empty() {
    let ep = EndPositions::build(&[], 0);
    assert!(ep.is_compact());
    assert_eq!(ep.get(0), None);
}

#[test]
fn test_all_zeros() {
    // All containers, no scalars — all return None (no advances)
    let positions = vec![0, 0, 0, 0, 0];
    let ep = EndPositions::build(&positions, 100);
    assert!(ep.is_compact());
    for i in 0..5 {
        assert_eq!(ep.get(i), None, "get({i}) should be None");
    }
}

#[test]
fn test_simple_scalars() {
    // BP opens: container(0), scalar(10), scalar(20), container(0), scalar(30)
    // After filling: [0, 10, 20, 20, 30]
    let positions = vec![0, 10, 20, 0, 30];
    let ep = EndPositions::build(&positions, 100);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container (advance_count == 0)
    assert_eq!(ep.get(1), Some(10)); // scalar
    assert_eq!(ep.get(2), Some(20)); // scalar
                                     // Container between scalars: returns previous scalar's end (20)
    assert_eq!(ep.get(3), Some(20));
    assert_eq!(ep.get(4), Some(30)); // scalar
    assert_eq!(ep.get(5), None); // out of bounds
}

#[test]
fn test_duplicate_end_positions() {
    // Multiple scalars ending at the same position (unlikely but possible)
    let positions = vec![0, 10, 10, 20, 20, 20];
    // After filling: [0, 10, 10, 20, 20, 20]
    let ep = EndPositions::build(&positions, 100);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container
    assert_eq!(ep.get(1), Some(10));
    assert_eq!(ep.get(2), Some(10));
    assert_eq!(ep.get(3), Some(20));
    assert_eq!(ep.get(4), Some(20));
    assert_eq!(ep.get(5), Some(20));
}

#[test]
fn test_non_monotonic_falls_back_to_dense() {
    // Non-monotonic non-zero positions: 20, 10
    let positions = vec![0, 20, 10, 0, 30];
    let ep = EndPositions::build(&positions, 100);
    assert!(!ep.is_compact()); // Should use Dense fallback

    assert_eq!(ep.get(0), None);
    assert_eq!(ep.get(1), Some(20));
    assert_eq!(ep.get(2), Some(10));
    assert_eq!(ep.get(3), None);
    assert_eq!(ep.get(4), Some(30));
}

#[test]
fn test_all_scalars() {
    // No containers, all scalars
    let positions = vec![5, 10, 15, 20, 25];
    let ep = EndPositions::build(&positions, 100);
    assert!(ep.is_compact());

    for (i, &expected) in positions.iter().enumerate() {
        assert_eq!(ep.get(i), Some(expected as usize), "get({i}) failed");
    }
}

#[test]
fn test_single_scalar() {
    let positions = vec![0, 42, 0];
    // After filling: [0, 42, 42]
    let ep = EndPositions::build(&positions, 100);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container
    assert_eq!(ep.get(1), Some(42)); // scalar
                                     // Container after scalar: returns previous value (42)
    assert_eq!(ep.get(2), Some(42));
}

#[test]
fn test_memory_savings() {
    // Simulate realistic YAML: ~40% containers (zeros), ~60% scalars
    let mut positions = Vec::with_capacity(1000);
    let mut pos = 5u32;
    for i in 0..1000 {
        if i % 5 < 2 {
            // Container
            positions.push(0);
        } else {
            // Scalar
            positions.push(pos);
            pos += 7 + (i as u32 % 15);
        }
    }

    let text_len = pos as usize + 100;
    let ep = EndPositions::build(&positions, text_len);
    assert!(ep.is_compact());

    let vec_size = positions.len() * 4;
    let ep_size = ep.heap_size();

    eprintln!(
        "Memory: Vec<u32>={} bytes, EndPositions={} bytes ({:.2}x compression)",
        vec_size,
        ep_size,
        vec_size as f64 / ep_size as f64
    );

    // Should achieve meaningful compression
    assert!(
        ep_size < vec_size,
        "EndPositions {ep_size} should be smaller than Vec<u32> {vec_size}"
    );

    // Verify scalar values are correct
    for (i, &expected) in positions.iter().enumerate() {
        let got = ep.get(i);
        if expected > 0 {
            assert_eq!(
                got,
                Some(expected as usize),
                "get({i}) failed: expected {expected}, got {got:?}"
            );
        }
        // Containers may return Some(prev_value) or None — don't check
    }
}

#[test]
fn test_realistic_yaml_pattern() {
    // Simulate: mapping(0), key_scalar(5), value_scalar(11), key_scalar(15), value_scalar(22)
    // After filling: [0, 5, 11, 15, 22]
    let positions = vec![0, 5, 11, 15, 22];
    let ep = EndPositions::build(&positions, 30);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container
    assert_eq!(ep.get(1), Some(5));
    assert_eq!(ep.get(2), Some(11));
    assert_eq!(ep.get(3), Some(15));
    assert_eq!(ep.get(4), Some(22));
}

#[test]
fn test_large_positions() {
    // Test with positions near u32 range
    // After filling: [0, 100000, 200000, 200000, 300000]
    let positions = vec![0, 100_000, 200_000, 0, 300_000];
    let ep = EndPositions::build(&positions, 400_000);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container
    assert_eq!(ep.get(1), Some(100_000));
    assert_eq!(ep.get(2), Some(200_000));
    // Container between scalars: returns previous value (200000)
    assert_eq!(ep.get(3), Some(200_000));
    assert_eq!(ep.get(4), Some(300_000));
}

#[test]
fn test_many_elements_with_samples() {
    // Test with enough elements to exercise select samples (> 256)
    let mut positions = Vec::with_capacity(1000);
    let mut pos = 1u32;
    for i in 0..1000 {
        if i % 3 == 0 {
            positions.push(0); // container
        } else {
            positions.push(pos);
            pos += 5;
        }
    }

    let text_len = pos as usize + 100;
    let ep = EndPositions::build(&positions, text_len);
    assert!(ep.is_compact());

    // Verify scalar values are correct
    for (i, &expected) in positions.iter().enumerate() {
        let got = ep.get(i);
        if expected > 0 {
            assert_eq!(got, Some(expected as usize), "get({i}) failed");
        }
        // Containers may return Some(prev_value) or None
    }
}

#[test]
fn test_real_yaml_compression() {
    // Generate a realistic YAML structure and measure EndPositions savings
    let mut yaml = String::new();
    for i in 0..500 {
        yaml.push_str(&format!("key_{i}: value_{i}\n"));
    }
    yaml.push_str("nested:\n");
    for i in 0..200 {
        yaml.push_str(&format!("  sub_{i}: sub_val_{i}\n"));
    }
    yaml.push_str("list:\n");
    for i in 0..300 {
        yaml.push_str(&format!("  - item_{i}\n"));
    }

    let semi = super::super::parser::build_semi_index(yaml.as_bytes()).unwrap();
    let text_len = yaml.len();
    let dense_size = semi.bp_to_text_end.len() * 4;
    let ep = EndPositions::build(&semi.bp_to_text_end, text_len);
    let compact_size = ep.heap_size();

    let num_opens = semi.bp_to_text_end.len();
    let num_nonzero = semi.bp_to_text_end.iter().filter(|&&v| v > 0).count();

    eprintln!(
        "Real YAML ({} bytes, {} opens, {} scalars): Vec<u32>={} bytes, EndPositions={} bytes ({:.2}x compression)",
        text_len, num_opens, num_nonzero, dense_size, compact_size,
        dense_size as f64 / compact_size as f64
    );

    assert!(ep.is_compact(), "Real YAML should use compact encoding");
    assert!(compact_size < dense_size, "Compact should be smaller");

    // Verify correctness: scalar values must match
    for (i, &expected) in semi.bp_to_text_end.iter().enumerate() {
        let got = ep.get(i);
        if expected > 0 {
            assert_eq!(got, Some(expected as usize), "open {i} mismatch");
        }
        // Containers (expected == 0) may return Some(prev_value) or None
    }
}

#[test]
fn test_end_position_at_text_len() {
    // Edge case: end position equals text_len (scalar ending at EOF).
    // This can happen when the last scalar has no trailing newline.
    // After filling: [0, 64]
    let positions = vec![0, 64];
    let ep = EndPositions::build(&positions, 64);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container
    assert_eq!(ep.get(1), Some(64));
}

#[test]
fn test_end_position_at_text_len_multiple_of_64() {
    // Regression test: text_len is a multiple of 64, and the last scalar
    // ends exactly at text_len. The IB bitmap must accommodate this extra bit.
    // After filling: [0, 50, 100, 100, 192]
    let positions = vec![0, 50, 100, 0, 192];
    let ep = EndPositions::build(&positions, 192);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container
    assert_eq!(ep.get(1), Some(50));
    assert_eq!(ep.get(2), Some(100));
    // Container between scalars: returns previous value (100)
    assert_eq!(ep.get(3), Some(100));
    assert_eq!(ep.get(4), Some(192));
}

#[test]
fn test_containers_between_scalars_return_previous() {
    // Explicit test for the 2-bitmap behavior: containers between scalars
    // return the previous scalar's end position.
    let positions = vec![0, 10, 0, 0, 20, 0, 30];
    // After filling: [0, 10, 10, 10, 20, 20, 30]
    let ep = EndPositions::build(&positions, 100);
    assert!(ep.is_compact());

    assert_eq!(ep.get(0), None); // leading container
    assert_eq!(ep.get(1), Some(10)); // scalar
    assert_eq!(ep.get(2), Some(10)); // container → prev scalar (10)
    assert_eq!(ep.get(3), Some(10)); // container → prev scalar (10)
    assert_eq!(ep.get(4), Some(20)); // scalar
    assert_eq!(ep.get(5), Some(20)); // container → prev scalar (20)
    assert_eq!(ep.get(6), Some(30)); // scalar
}

#[test]
fn test_random_access_after_sequential() {
    // Test backwards jump resets cursor correctly
    let positions = vec![5, 10, 15, 20, 25];
    let ep = EndPositions::build(&positions, 100);

    // Sequential access
    assert_eq!(ep.get(0), Some(5));
    assert_eq!(ep.get(1), Some(10));
    assert_eq!(ep.get(2), Some(15));

    // Backwards jump
    assert_eq!(ep.get(0), Some(5));
    assert_eq!(ep.get(1), Some(10));

    // Forward again
    assert_eq!(ep.get(3), Some(20));
    assert_eq!(ep.get(4), Some(25));
}

/// Monotonically non-decreasing, non-zero positions with irregular
/// (non-arithmetic) gaps. A plain `i * constant` sequence can
/// accidentally make every `SELECT_SAMPLE_RATE`-th select sample land
/// exactly on a 64-bit word boundary (e.g. any multiple of 256, since
/// 256 is itself a multiple of 64) — which would silently stop a test
/// from ever exercising `get_random`'s within-word case, the one an
/// earlier (broken) version of the #171-review fix got wrong. Irregular
/// gaps avoid that trap.
fn irregular_positions(n: usize, seed: u64) -> Vec<u32> {
    use rand::{RngExt, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    let mut rng = ChaCha8Rng::seed_from_u64(seed);
    let mut pos = 0u32;
    (0..n)
        .map(|_| {
            pos += rng.random_range(1..=6);
            pos
        })
        .collect()
}

/// A backward jump (`get_random`) must leave the cursor correctly seeded
/// for the *next* sequential call, not just for the jump itself.
/// `test_random_access_after_sequential` above (5 entries) is far too
/// small to exercise the select-sample path this needs.
#[test]
fn test_get_random_then_sequential_resumes_correctly() {
    let positions = irregular_positions(2000, 1);
    let ep = EndPositions::build(&positions, 20_000);
    assert!(ep.is_compact());

    for (i, &pos) in positions.iter().enumerate() {
        assert_eq!(ep.get(i), Some(pos as usize), "forward pass 1, i={i}");
    }
    for (i, &pos) in positions.iter().enumerate() {
        assert_eq!(ep.get(i), Some(pos as usize), "forward pass 2, i={i}");
    }

    for &jump_to in &[0, 1, 63, 64, 65, 255, 256, 257, 511, 1000, 1999] {
        for (i, &pos) in positions.iter().enumerate().skip(jump_to) {
            assert_eq!(
                ep.get(i),
                Some(pos as usize),
                "after jump to {jump_to}, i={i}"
            );
        }
    }
}

#[test]
fn test_get_random_access_pattern_matches_reference() {
    use rand::{RngExt, SeedableRng};
    use rand_chacha::ChaCha8Rng;

    let positions = irregular_positions(3000, 2);
    let ep = EndPositions::build(&positions, 20_000);
    assert!(ep.is_compact());

    let mut rng = ChaCha8Rng::seed_from_u64(171);
    for _ in 0..20_000 {
        let i = rng.random_range(0..positions.len());
        assert_eq!(
            ep.get(i),
            Some(positions[i] as usize),
            "random access i={i}"
        );
    }
}

/// #8992: a node asked for again answers the same and leaves the cursor usable, however the
/// cursor got there. The first nodes have no end before them (`None`), and a zero entry
/// answers the end before it.
#[test]
fn test_repeated_gets_answer_the_same_node_8992() {
    let mut positions = irregular_positions(6000, 5);
    positions[0] = 0;
    positions[1] = 0;
    for i in (4..positions.len()).step_by(3) {
        positions[i] = 0;
    }
    let expected: Vec<Option<usize>> = positions
        .iter()
        .scan(None, |last, &pos| {
            if pos > 0 {
                *last = Some(pos as usize);
            }
            Some(*last)
        })
        .collect();
    let ep = EndPositions::build(&positions, 40_000);
    assert!(ep.is_compact());
    let steps = 0..200;
    let hops = [5000, 3, 4, 4500, 2, 5999, 0, 1, 2];
    for i in steps.chain(hops) {
        for ask in 0..3 {
            assert_eq!(ep.get(i), expected[i], "node {i}, ask {ask}");
        }
    }
}

/// #4871: a hop forward of more than a few select samples is answered by the sampled select, and
/// the cursor it leaves must still serve the next short hop and the next backward jump. The shape
/// is an alias read after its anchor: far ahead, far back, one step on, far ahead again.
#[test]
fn test_far_forward_hops_leave_the_cursor_usable_4871() {
    let positions = irregular_positions(6000, 4);
    let ep = EndPositions::build(&positions, 40_000);
    assert!(ep.is_compact());
    let at = |i: usize| ep.get(i);
    let mut anchor = 0usize;
    let mut alias = 3000usize;
    while alias < positions.len() {
        assert_eq!(at(alias), Some(positions[alias] as usize), "alias {alias}");
        assert_eq!(
            at(anchor),
            Some(positions[anchor] as usize),
            "anchor {anchor}"
        );
        assert_eq!(
            at(anchor + 1),
            Some(positions[anchor + 1] as usize),
            "next of anchor {anchor}"
        );
        anchor += 7;
        alias += 7;
    }
    // A long forward pass in one call, then short steps from where it landed.
    assert_eq!(at(5999), Some(positions[5999] as usize));
    assert_eq!(at(0), Some(positions[0] as usize));
    for i in (1..40).chain(2900..2940) {
        assert_eq!(at(i), Some(positions[i] as usize), "step {i}");
    }
}
