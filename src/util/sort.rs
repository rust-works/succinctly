//! Non-generic stable index-sort core (#7384).
//!
//! Rust's `slice::sort_by` monomorphizes the full `driftsort` implementation
//! (plus `smallsort`, `quicksort`, and `merge`) for every distinct `(T, F)`
//! pair — including every comparator closure inside a generic function over
//! `<W, Out, S, V>`. Routing stable sorts through a single non-generic
//! [`sort_indices_stable`] over `usize` with `&mut dyn FnMut(usize, usize) -> Ordering`
//! collapses all of those `driftsort` instantiations into one, while
//! [`apply_permutation`] reorders the slice in place in O(n) swaps.

use alloc::vec::Vec;
use core::cmp::Ordering;

/// Returns a permutation `order` of `0..len` stably sorted by `cmp(a, b)`.
///
/// Marked `#[inline(never)]` so `slice::sort_by` (`driftsort`) is instantiated
/// once across the crate (for `usize` + `&mut dyn FnMut`), rather than once per
/// `(T, closure)` call site.
#[inline(never)]
pub(crate) fn sort_indices_stable(
    len: usize,
    cmp: &mut dyn FnMut(usize, usize) -> Ordering,
) -> Vec<usize> {
    let mut order: Vec<usize> = (0..len).collect();
    order.sort_by(|&a, &b| cmp(a, b));
    order
}

/// Applies `order` in place so that the new `items[i]` is the old `items[order[i]]`.
///
/// Marks visited slots directly in `order` with `usize::MAX`, avoiding a second
/// `Vec<bool>` allocation. `order` must be a permutation of `0..items.len()`.
pub(crate) fn apply_permutation<T>(items: &mut [T], order: &mut [usize]) {
    debug_assert_eq!(items.len(), order.len());
    const VISITED: usize = usize::MAX;
    for start in 0..order.len() {
        let first = order[start];
        if first == VISITED || first == start {
            order[start] = VISITED;
            continue;
        }
        let mut at = start;
        loop {
            let next = order[at];
            order[at] = VISITED;
            if next == start {
                break;
            }
            items.swap(at, next);
            at = next;
        }
    }
}

/// Stably sorts `(i64, u32)` key-index pairs by key, breaking ties by original
/// index so `sort_unstable_by` produces a stable order with zero merge buffer.
///
/// Marked `#[inline(never)]` so the monomorphic `ipnsort` instantiation is
/// shared across all callers (#7384).
#[inline(never)]
pub(crate) fn sort_i64_pairs(pairs: &mut [(i64, u32)]) {
    pairs.sort_unstable_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
}

/// Stably sorts `(f64, u32)` key-index pairs by `f64::total_cmp`, breaking ties
/// by original index. Callers must canonicalize `-0.0` to `+0.0` and exclude NaN.
#[inline(never)]
pub(crate) fn sort_f64_pairs(pairs: &mut [(f64, u32)]) {
    pairs.sort_unstable_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
}

/// Stably sorts `(&str, u32)` key-index pairs lexicographically, breaking ties
/// by original index.
#[inline(never)]
pub(crate) fn sort_str_pairs(pairs: &mut [(&str, u32)]) {
    pairs.sort_unstable_by(|a, b| a.0.cmp(b.0).then_with(|| a.1.cmp(&b.1)));
}

/// Applies a `u32` index permutation `order` in place (half the index memory of
/// `apply_permutation` for slices shorter than `u32::MAX`).
pub(crate) fn apply_permutation_u32<T>(items: &mut [T], order: &mut [u32]) {
    debug_assert_eq!(items.len(), order.len());
    const VISITED: u32 = u32::MAX;
    for start in 0..order.len() {
        let first = order[start];
        if first == VISITED || first as usize == start {
            order[start] = VISITED;
            continue;
        }
        let mut at = start;
        loop {
            let next = order[at] as usize;
            order[at] = VISITED;
            if next == start {
                break;
            }
            items.swap(at, next);
            at = next;
        }
    }
}

/// Applies the `u32` permutation stored in the `.1` field of `order` in place,
/// avoiding a second `Vec<u32>` allocation when the caller already holds
/// `Vec<(K, u32)>`.
pub(crate) fn apply_permutation_pairs<T, K>(items: &mut [T], order: &mut [(K, u32)]) {
    debug_assert_eq!(items.len(), order.len());
    const VISITED: u32 = u32::MAX;
    for start in 0..order.len() {
        let first = order[start].1;
        if first == VISITED || first as usize == start {
            order[start].1 = VISITED;
            continue;
        }
        let mut at = start;
        loop {
            let next = order[at].1 as usize;
            order[at].1 = VISITED;
            if next == start {
                break;
            }
            items.swap(at, next);
            at = next;
        }
    }
}

/// Stably sorts `items` with `cmp` using the single crate-wide
/// [`sort_indices_stable`] core.
pub(crate) fn sort_slice_by<T>(items: &mut [T], mut cmp: impl FnMut(&T, &T) -> Ordering) {
    if items.len() <= 1 {
        return;
    }
    let mut order = {
        let slice: &[T] = items;
        sort_indices_stable(slice.len(), &mut |a, b| cmp(&slice[a], &slice[b]))
    };
    apply_permutation(items, &mut order);
}

/// Stably sorts `items` by key `key` using the single crate-wide
/// [`sort_indices_stable`] core.
pub(crate) fn sort_slice_by_key<T, K: Ord>(items: &mut [T], mut key: impl FnMut(&T) -> K) {
    sort_slice_by(items, |a, b| key(a).cmp(&key(b)));
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::string::String;
    use alloc::vec;

    #[test]
    fn apply_permutation_edge_cases() {
        // Empty
        let mut empty: Vec<i32> = vec![];
        let mut order: Vec<usize> = vec![];
        apply_permutation(&mut empty, &mut order);
        assert_eq!(empty, Vec::<i32>::new());

        // Single element
        let mut one = vec![42];
        let mut order = vec![0];
        apply_permutation(&mut one, &mut order);
        assert_eq!(one, vec![42]);

        // Already sorted (all fixed points)
        let mut sorted = vec![10, 20, 30, 40];
        let mut order = vec![0, 1, 2, 3];
        apply_permutation(&mut sorted, &mut order);
        assert_eq!(sorted, vec![10, 20, 30, 40]);

        // Reversed (disjoint 2-cycles + odd middle fixed point)
        let mut rev = vec!['a', 'b', 'c', 'd', 'e'];
        let mut order = vec![4, 3, 2, 1, 0];
        apply_permutation(&mut rev, &mut order);
        assert_eq!(rev, vec!['e', 'd', 'c', 'b', 'a']);

        // Single 3-cycle
        let mut rot = vec![String::from("a"), String::from("b"), String::from("c")];
        let mut order = vec![1, 2, 0];
        apply_permutation(&mut rot, &mut order);
        assert_eq!(rot, vec!["b", "c", "a"]);

        // Multiple disjoint cycles (lengths 3, 1, 2, 4) with heap-allocated non-Copy Strings
        let mut items: Vec<String> = (0..10).map(|i| alloc::format!("v{i}")).collect();
        let mut order = vec![1, 2, 0, 3, 5, 4, 7, 8, 9, 6];
        let expected: Vec<String> = order.iter().map(|&i| items[i].clone()).collect();
        apply_permutation(&mut items, &mut order);
        assert_eq!(items, expected);
    }

    #[test]
    fn sort_indices_and_slice_match_std_stably() {
        for len in [0usize, 1, 2, 3, 4, 15, 19, 20, 21, 50, 257] {
            // Many duplicate keys to exercise stability across small and large runs.
            let original: Vec<(u32, usize)> = (0..len)
                .map(|i| (((i as u32).wrapping_mul(2654435761) >> 7) % 7, i))
                .collect();
            let mut expected = original.clone();
            expected.sort_by_key(|a| a.0);

            let order = sort_indices_stable(original.len(), &mut |a, b| {
                original[a].0.cmp(&original[b].0)
            });
            let via_order: Vec<_> = order.iter().map(|&i| original[i]).collect();
            assert_eq!(via_order, expected, "sort_indices_stable len={len}");

            let mut by_cmp = original.clone();
            sort_slice_by(&mut by_cmp, |a, b| a.0.cmp(&b.0));
            assert_eq!(by_cmp, expected, "sort_slice_by len={len}");

            let mut by_key = original.clone();
            sort_slice_by_key(&mut by_key, |&(k, _)| k);
            assert_eq!(by_key, expected, "sort_slice_by_key len={len}");
        }
    }

    #[test]
    fn pair_sorts_and_u32_permutations_are_stable() {
        // i64 pairs + apply_permutation_pairs
        let mut items = vec!["a", "b", "c", "d", "e", "f"];
        let mut pairs: Vec<(i64, u32)> = vec![(3, 0), (1, 1), (3, 2), (-2, 3), (1, 4), (0, 5)];
        sort_i64_pairs(&mut pairs);
        apply_permutation_pairs(&mut items, &mut pairs);
        assert_eq!(items, vec!["d", "f", "b", "e", "a", "c"]);

        // f64 pairs (with canonicalized 0.0) + apply_permutation_pairs
        let mut items = vec![0, 1, 2, 3, 4];
        let mut pairs: Vec<(f64, u32)> = vec![(2.5, 0), (0.0, 1), (-1.5, 2), (0.0, 3), (2.5, 4)];
        sort_f64_pairs(&mut pairs);
        apply_permutation_pairs(&mut items, &mut pairs);
        assert_eq!(items, vec![2, 1, 3, 0, 4]);

        // &str pairs + apply_permutation_u32
        let mut items = vec![
            String::from("cherry"),
            String::from("apple"),
            String::from("cherry"),
            String::from("banana"),
            String::from("apple"),
        ];
        let mut order: Vec<u32> = {
            let mut pairs: Vec<(&str, u32)> = items
                .iter()
                .enumerate()
                .map(|(i, s)| (s.as_str(), i as u32))
                .collect();
            sort_str_pairs(&mut pairs);
            pairs.into_iter().map(|(_, idx)| idx).collect()
        };
        assert_eq!(order, vec![1, 4, 3, 0, 2]);
        apply_permutation_u32(&mut items, &mut order);
        assert_eq!(items, vec!["apple", "apple", "banana", "cherry", "cherry"]);
    }
}
