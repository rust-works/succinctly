use super::*;

#[test]
fn test_empty() {
    let ef = EliasFano::build(&[]);
    assert!(ef.is_empty());
    assert_eq!(ef.len(), 0);
    assert_eq!(ef.get(0), None);

    let cursor = ef.cursor();
    assert!(cursor.is_exhausted());
    assert_eq!(cursor.current(), None);
}

#[test]
fn test_single_element() {
    let ef = EliasFano::build(&[42]);
    assert_eq!(ef.len(), 1);
    assert_eq!(ef.get(0), Some(42));
    assert_eq!(ef.get(1), None);

    let mut cursor = ef.cursor();
    assert_eq!(cursor.current(), Some(42));
    assert_eq!(cursor.advance_one(), None);
    assert!(cursor.is_exhausted());
}

#[test]
fn test_sequential_values() {
    let values: Vec<u32> = (0..100).collect();
    let ef = EliasFano::build(&values);

    assert_eq!(ef.len(), 100);

    // Test random access
    for (i, &v) in values.iter().enumerate() {
        assert_eq!(ef.get(i), Some(v), "get({i}) failed");
    }

    // Test cursor iteration
    let mut cursor = ef.cursor();
    for &expected in &values {
        assert_eq!(cursor.current(), Some(expected));
        cursor.advance_one();
    }
    assert!(cursor.is_exhausted());
}

#[test]
fn test_sparse_values() {
    let values = vec![0, 15, 23, 45, 52, 78, 120, 256, 1000, 5000];
    let ef = EliasFano::build(&values);

    assert_eq!(ef.len(), values.len());

    // Test random access
    for (i, &v) in values.iter().enumerate() {
        assert_eq!(ef.get(i), Some(v), "get({i}) failed");
    }

    // Test cursor iteration
    let collected: Vec<u32> = ef.into_iter().collect();
    assert_eq!(collected, values);
}

#[test]
fn test_advance_by() {
    let values: Vec<u32> = (0..1000).map(|i| i * 10).collect();
    let ef = EliasFano::build(&values);

    let mut cursor = ef.cursor();
    assert_eq!(cursor.current(), Some(0));

    // Advance by 5
    assert_eq!(cursor.advance_by(5), Some(50));
    assert_eq!(cursor.index(), 5);

    // Advance by 10
    assert_eq!(cursor.advance_by(10), Some(150));
    assert_eq!(cursor.index(), 15);

    // Advance by 100 (uses seek path)
    assert_eq!(cursor.advance_by(100), Some(1150));
    assert_eq!(cursor.index(), 115);
}

#[test]
fn test_seek() {
    let values: Vec<u32> = (0..500).map(|i| i * 7).collect();
    let ef = EliasFano::build(&values);

    let mut cursor = ef.cursor();

    // Seek forward
    assert_eq!(cursor.seek(100), Some(700));
    assert_eq!(cursor.index(), 100);

    // Seek backward (resets state)
    assert_eq!(cursor.seek(50), Some(350));
    assert_eq!(cursor.index(), 50);

    // Seek to end
    assert_eq!(cursor.seek(499), Some(3493));
    assert_eq!(cursor.index(), 499);

    // Seek past end
    assert_eq!(cursor.seek(500), None);
    assert!(cursor.is_exhausted());
}

#[test]
fn test_cursor_from() {
    let values: Vec<u32> = (0..100).map(|i| i * 3).collect();
    let ef = EliasFano::build(&values);

    let cursor = ef.cursor_from(50);
    assert_eq!(cursor.index(), 50);
    assert_eq!(cursor.current(), Some(150));

    let cursor_end = ef.cursor_from(100);
    assert!(cursor_end.is_exhausted());
}

#[test]
fn test_cursor_from_comprehensive() {
    // Test with realistic bp_to_text-like data
    let mut values = Vec::with_capacity(1000);
    let mut pos = 0u32;
    for i in 0..1000 {
        values.push(pos);
        // Varying gaps like real bp_to_text
        pos += if i % 10 == 0 {
            50 + (i as u32 % 100)
        } else {
            10 + (i as u32 % 20)
        };
    }
    let ef = EliasFano::build(&values);

    // cursor_from(0) should equal cursor()
    let cursor0 = ef.cursor_from(0);
    let cursor = ef.cursor();
    assert_eq!(cursor0.index(), cursor.index());
    assert_eq!(cursor0.current(), cursor.current());

    // Test various positions
    for &idx in &[0, 1, 10, 50, 100, 255, 256, 257, 500, 512, 513, 999] {
        let cursor = ef.cursor_from(idx);
        assert_eq!(cursor.index(), idx, "cursor_from({idx}).index()");
        assert_eq!(
            cursor.current(),
            Some(values[idx]),
            "cursor_from({idx}).current()"
        );
    }

    // cursor_from past end
    assert!(ef.cursor_from(1000).is_exhausted());
    assert!(ef.cursor_from(1001).is_exhausted());
    assert!(ef.cursor_from(usize::MAX).is_exhausted());
}

#[test]
fn test_cursor_from_then_iterate() {
    let values: Vec<u32> = (0..500).map(|i| i * 7).collect();
    let ef = EliasFano::build(&values);

    // Start from middle, iterate to end
    let mut cursor = ef.cursor_from(250);
    let mut collected = Vec::new();
    while let Some(v) = cursor.current() {
        collected.push(v);
        cursor.advance_one();
    }
    assert_eq!(collected, values[250..].to_vec());

    // Start from near end
    let mut cursor = ef.cursor_from(495);
    let mut collected = Vec::new();
    while let Some(v) = cursor.current() {
        collected.push(v);
        cursor.advance_one();
    }
    assert_eq!(collected, values[495..].to_vec());
}

#[test]
fn test_cursor_from_then_advance_by() {
    let values: Vec<u32> = (0..1000).map(|i| i * 5).collect();
    let ef = EliasFano::build(&values);

    // Start from position 100, skip by 50
    let mut cursor = ef.cursor_from(100);
    assert_eq!(cursor.current(), Some(500));
    assert_eq!(cursor.advance_by(50), Some(750)); // position 150
    assert_eq!(cursor.index(), 150);
    assert_eq!(cursor.advance_by(100), Some(1250)); // position 250
    assert_eq!(cursor.index(), 250);

    // Skip to near end
    assert_eq!(cursor.advance_by(740), Some(4950)); // position 990
    assert_eq!(cursor.index(), 990);

    // Skip past end
    assert_eq!(cursor.advance_by(100), None);
    assert!(cursor.is_exhausted());
}

#[test]
fn test_cursor_from_at_sample_boundaries() {
    // Create data that spans multiple select sample boundaries (every 256 elements)
    let values: Vec<u32> = (0..1000).map(|i| i * 5).collect();
    let ef = EliasFano::build(&values);

    // Test positions around sample boundaries
    for boundary in [256i32, 512, 768] {
        for offset in [-2, -1, 0, 1, 2] {
            let idx = (boundary + offset) as usize;
            if idx < values.len() {
                let cursor = ef.cursor_from(idx);
                assert_eq!(
                    cursor.current(),
                    Some(values[idx]),
                    "cursor_from({idx}) near boundary {boundary}"
                );
            }
        }
    }
}

#[test]
fn test_predecessor_empty() {
    let ef = EliasFano::build(&[]);
    assert_eq!(ef.predecessor(0), None);
    assert_eq!(ef.predecessor(u32::MAX), None);
}

#[test]
fn test_predecessor_single_element() {
    let ef = EliasFano::build(&[42]);
    assert_eq!(ef.predecessor(41), None, "below the only element");
    assert_eq!(ef.predecessor(42), Some((0, 42)), "exact hit");
    assert_eq!(ef.predecessor(43), Some((0, 42)), "above the only element");
}

#[test]
fn test_predecessor_exact_and_between() {
    let values = [0u32, 15, 23, 45, 52, 78, 120, 256];
    let ef = EliasFano::build(&values);

    for (i, &v) in values.iter().enumerate() {
        assert_eq!(ef.predecessor(v), Some((i, v)), "exact hit on {v}");
    }

    assert_eq!(ef.predecessor(1), Some((0, 0)));
    assert_eq!(ef.predecessor(14), Some((0, 0)));
    assert_eq!(ef.predecessor(22), Some((1, 15)));
    assert_eq!(ef.predecessor(255), Some((6, 120)));
    assert_eq!(ef.predecessor(u32::MAX), Some((7, 256)), "past the end");
}

#[test]
fn test_predecessor_below_first() {
    // The first element is non-zero, so small queries have no predecessor.
    let ef = EliasFano::build(&[10, 20, 30]);
    assert_eq!(ef.predecessor(0), None);
    assert_eq!(ef.predecessor(9), None);
    assert_eq!(ef.predecessor(10), Some((0, 10)));
}

#[test]
fn test_predecessor_duplicates_returns_last() {
    // Elias-Fano permits non-decreasing input; the contract is that
    // `predecessor` returns the LAST index holding the answer.
    let ef = EliasFano::build(&[5, 7, 7, 7, 9]);
    assert_eq!(ef.predecessor(7), Some((3, 7)));
    assert_eq!(ef.predecessor(8), Some((3, 7)));
    assert_eq!(ef.predecessor(9), Some((4, 9)));
}

#[test]
fn test_predecessor_across_sample_boundaries() {
    // Crosses SELECT_SAMPLE_RATE (256) and 2x it.
    let values: Vec<u32> = (0..1000).map(|i| i * 5).collect();
    let ef = EliasFano::build(&values);

    for idx in [0usize, 255, 256, 257, 511, 512, 513, 999] {
        let v = values[idx];
        assert_eq!(ef.predecessor(v), Some((idx, v)), "exact hit at {idx}");
        // v + 1..v + 5 all resolve back to the same element.
        assert_eq!(ef.predecessor(v + 3), Some((idx, v)), "gap after {idx}");
    }
}

#[test]
fn test_predecessor_matches_partition_point() {
    // Exhaustive cross-check against the obvious slice implementation.
    let values: Vec<u32> = (0..300).map(|i| i * 3 + 7).collect();
    let ef = EliasFano::build(&values);

    for query in 0..(values[values.len() - 1] + 5) {
        let expected = match values.partition_point(|&x| x <= query) {
            0 => None,
            n => Some((n - 1, values[n - 1])),
        };
        assert_eq!(ef.predecessor(query), expected, "query {query}");
    }
}

#[test]
fn test_large_values() {
    // Test with values near u32::MAX
    let values = vec![
        0,
        1_000_000,
        100_000_000,
        1_000_000_000,
        u32::MAX - 1000,
        u32::MAX,
    ];
    let ef = EliasFano::build(&values);

    for (i, &v) in values.iter().enumerate() {
        assert_eq!(ef.get(i), Some(v), "get({i}) failed");
    }

    let collected: Vec<u32> = ef.into_iter().collect();
    assert_eq!(collected, values);
}

#[test]
fn test_duplicate_values() {
    // Elias-Fano supports duplicates (monotonically non-decreasing)
    let values = vec![0, 0, 5, 5, 5, 10, 10, 20];
    let ef = EliasFano::build(&values);

    let collected: Vec<u32> = ef.into_iter().collect();
    assert_eq!(collected, values);
}

#[test]
fn test_heap_size() {
    let values: Vec<u32> = (0..10000).map(|i| i * 10).collect();
    let ef = EliasFano::build(&values);

    let vec_size = values.len() * 4; // 40,000 bytes
    let ef_size = ef.heap_size();

    // EF should be significantly smaller
    assert!(
        ef_size < vec_size,
        "EF size {ef_size} should be less than Vec size {vec_size}"
    );

    // Print compression ratio for inspection
    let ratio = vec_size as f64 / ef_size as f64;
    eprintln!("Compression: {vec_size} bytes -> {ef_size} bytes ({ratio:.2}x)");
}

#[test]
fn test_iterator() {
    let values: Vec<u32> = (0..50).map(|i| i * i).collect();
    let ef = EliasFano::build(&values);

    // Test iterator
    let collected: Vec<u32> = ef.into_iter().collect();
    assert_eq!(collected, values);

    // Test size_hint
    let iter = ef.into_iter();
    assert_eq!(iter.size_hint(), (50, Some(50)));
}

#[test]
fn test_many_elements_with_samples() {
    // Test with more elements than sample rate to exercise sampling
    let values: Vec<u32> = (0..1000).map(|i| i * 5).collect();
    let ef = EliasFano::build(&values);

    // Random access should work with samples
    assert_eq!(ef.get(0), Some(0));
    assert_eq!(ef.get(256), Some(1280)); // At sample boundary
    assert_eq!(ef.get(512), Some(2560)); // At sample boundary
    assert_eq!(ef.get(999), Some(4995));

    // Cursor seek should use samples
    let mut cursor = ef.cursor();
    assert_eq!(cursor.seek(300), Some(1500));
    assert_eq!(cursor.seek(600), Some(3000));
}

/// Benchmark comparing Vec<u32> vs EliasFano for different access patterns.
/// Run with: cargo test --release benchmark_access_patterns -- --nocapture --ignored
#[test]
#[ignore]
fn benchmark_access_patterns() {
    use std::time::Instant;

    // Simulate realistic bp_to_text: positions with small gaps (10-100 bytes typical)
    let n = 100_000;
    let mut values = Vec::with_capacity(n);
    let mut pos = 0u32;
    for i in 0..n {
        values.push(pos);
        // Varying gaps: small for scalars, larger for containers
        pos += if i % 10 == 0 {
            50 + (i as u32 % 100)
        } else {
            10 + (i as u32 % 20)
        };
    }

    let ef = EliasFano::build(&values);

    eprintln!("\n=== EliasFano Benchmark ===");
    eprintln!("Elements: {n}");
    eprintln!("Universe: {}", values.last().unwrap());
    eprintln!(
        "Size: Vec<u32>={} bytes, EliasFano={} bytes ({:.2}x compression)",
        n * 4,
        ef.heap_size(),
        (n * 4) as f64 / ef.heap_size() as f64
    );

    let iterations = 10;

    // 1. Sequential iteration (cursor advance_one)
    let start = Instant::now();
    for _ in 0..iterations {
        let mut cursor = ef.cursor();
        let mut sum = 0u64;
        while let Some(v) = cursor.current() {
            sum += v as u64;
            cursor.advance_one();
        }
        std::hint::black_box(sum);
    }
    let ef_seq_time = start.elapsed();

    let start = Instant::now();
    for _ in 0..iterations {
        let mut sum = 0u64;
        for &v in &values {
            sum += v as u64;
        }
        std::hint::black_box(sum);
    }
    let vec_seq_time = start.elapsed();

    eprintln!("\nSequential iteration ({n} elements × {iterations} iterations):");
    eprintln!(
        "  Vec<u32>:    {:?} ({:.1} ns/elem)",
        vec_seq_time,
        vec_seq_time.as_nanos() as f64 / (n * iterations) as f64
    );
    eprintln!(
        "  EliasFano:   {:?} ({:.1} ns/elem)",
        ef_seq_time,
        ef_seq_time.as_nanos() as f64 / (n * iterations) as f64
    );
    eprintln!(
        "  Ratio:       {:.2}x",
        ef_seq_time.as_nanos() as f64 / vec_seq_time.as_nanos() as f64
    );

    // 2. Random access
    let indices: Vec<usize> = (0..10000).map(|i| (i * 7) % n).collect();

    let start = Instant::now();
    for _ in 0..iterations {
        let mut sum = 0u64;
        for &i in &indices {
            sum += ef.get(i).unwrap() as u64;
        }
        std::hint::black_box(sum);
    }
    let ef_rand_time = start.elapsed();

    let start = Instant::now();
    for _ in 0..iterations {
        let mut sum = 0u64;
        for &i in &indices {
            sum += values[i] as u64;
        }
        std::hint::black_box(sum);
    }
    let vec_rand_time = start.elapsed();

    eprintln!(
        "\nRandom access ({} accesses × {} iterations):",
        indices.len(),
        iterations
    );
    eprintln!(
        "  Vec<u32>:    {:?} ({:.1} ns/access)",
        vec_rand_time,
        vec_rand_time.as_nanos() as f64 / (indices.len() * iterations) as f64
    );
    eprintln!(
        "  EliasFano:   {:?} ({:.1} ns/access)",
        ef_rand_time,
        ef_rand_time.as_nanos() as f64 / (indices.len() * iterations) as f64
    );
    eprintln!(
        "  Ratio:       {:.2}x",
        ef_rand_time.as_nanos() as f64 / vec_rand_time.as_nanos() as f64
    );

    // 3. Skip-by-small (advance_by with k=2..8, simulating next_sibling on nested structures)
    let start = Instant::now();
    for _ in 0..iterations {
        let mut cursor = ef.cursor();
        let mut sum = 0u64;
        let mut skip = 2;
        while let Some(v) = cursor.current() {
            sum += v as u64;
            cursor.advance_by(skip);
            skip = (skip % 7) + 2; // Vary skip 2-8
        }
        std::hint::black_box(sum);
    }
    let ef_skip_time = start.elapsed();

    let start = Instant::now();
    for _ in 0..iterations {
        let mut sum = 0u64;
        let mut i = 0;
        let mut skip = 2;
        while i < values.len() {
            sum += values[i] as u64;
            i += skip;
            skip = (skip % 7) + 2;
        }
        std::hint::black_box(sum);
    }
    let vec_skip_time = start.elapsed();

    eprintln!("\nSkip-by-small (advance_by 2-8 × {iterations} iterations):");
    eprintln!("  Vec<u32>:    {vec_skip_time:?}");
    eprintln!("  EliasFano:   {ef_skip_time:?}");
    eprintln!(
        "  Ratio:       {:.2}x",
        ef_skip_time.as_nanos() as f64 / vec_skip_time.as_nanos() as f64
    );
}
