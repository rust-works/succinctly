/// #7946: the bridge's sharing walk stops past its cap however the value spreads, wide or
/// deep, or one shared part placed many times, and a value built by sharing is settled far
/// below it, its written count doubling with each level while it holds a few more nodes, built
/// by placing one part twice or by two windows on one array.
#[test]
fn written_and_held_nodes_stops_at_its_cap_7946() {
    let wide = OwnedValue::Array(
        (0..1_000_000i64)
            .map(OwnedValue::Int)
            .collect::<Vec<_>>()
            .into(),
    );
    assert_eq!(wide.written_and_held_nodes(4096), None);
    assert_eq!(
        wide.written_and_held_nodes(u64::MAX),
        Some((1_000_001, 1_000_001))
    );
    let mut deep = OwnedValue::Null;
    for _ in 0..300 {
        let mut items: Vec<OwnedValue> = (0..20i64).map(OwnedValue::Int).collect();
        items.push(deep);
        deep = OwnedValue::Array(items.into());
    }
    assert_eq!(deep.written_and_held_nodes(4096), None);
    assert_eq!(
        deep.written_and_held_nodes(u64::MAX),
        Some((300 * 21 + 1, 300 * 21 + 1))
    );
    let mut dag = OwnedValue::Int(0);
    for _ in 0..40 {
        dag = OwnedValue::Array(vec![dag.clone(), dag].into());
    }
    // 2^40 leaves and 2^40 - 1 arrays written; 40 arrays and the bottom one's two leaves held.
    assert_eq!(dag.written_and_held_nodes(4096), Some(((1 << 41) - 1, 42)));
    // `reduce range(40) as $i (0; [., 1] | [.[0:2], .[0:1]])` (#7946's review): two windows on
    // one storage are two nodes, and the element they share is walked once, not once per
    // window. Written: `W(k) = 1 + (1 + W(k-1) + 1) + (1 + W(k-1))`, so `5 * 2^k - 4`. Held,
    // per level: the outer array, the two windows, the `1`; and the bottom `0`.
    let mut sliced = OwnedValue::Int(0);
    for _ in 0..40 {
        let pair = ArrayVec::from(vec![sliced, OwnedValue::Int(1)]);
        sliced = OwnedValue::Array(
            vec![
                OwnedValue::Array(pair.slice(0..2)),
                OwnedValue::Array(pair.slice(0..1)),
            ]
            .into(),
        );
    }
    assert_eq!(
        sliced.written_and_held_nodes(4096),
        Some((5 * (1 << 40) - 4, 4 * 40 + 1))
    );
    // One shared part placed a million times is a million visits, past the cap, though it
    // holds two nodes.
    let one = OwnedValue::Array(vec![OwnedValue::Int(1)].into());
    let placed = OwnedValue::Array(vec![one; 1_000_000].into());
    assert_eq!(placed.written_and_held_nodes(4096), None);
    assert_eq!(
        placed.written_and_held_nodes(u64::MAX),
        Some((1 + 2 * 1_000_000, 3))
    );
}

/// #8419: [`OwnedValue::reaches_nan_literal`] visits each shared storage once, so a value whose
/// spelled-out tree doubles at every level costs its distinct nodes, linear in the depth,
/// where a walk of every path visited 2^40 of them: its plain walk gives up at its budget, and
/// the memo walk that follows visits a few nodes per level. Two windows on one storage are
/// answered from its running counts: the window that leaves the literal out does not reach
/// it. A small value is answered by the plain walk alone.
#[test]
fn reaches_nan_literal_visits_each_shared_storage_once_8419() {
    /// The answer, the plain walk's visits and the memo walk's.
    fn visits(value: &OwnedValue) -> (bool, u64, u64) {
        NAN_LITERAL_PLAIN_WALK_VISITS.with(|visits| visits.set(0));
        NAN_LITERAL_WALK_VISITS.with(|visits| visits.set(0));
        let reaches = value.reaches_nan_literal();
        (
            reaches,
            NAN_LITERAL_PLAIN_WALK_VISITS.with(core::cell::Cell::get),
            NAN_LITERAL_WALK_VISITS.with(core::cell::Cell::get),
        )
    }
    let gave_up = NAN_LITERAL_PLAIN_VISITS as u64 + 1;
    let nan = || OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".nan".into());
    // `reduce range(40) as $i (0; [., 1] | [.[0:2], .[0:1]])`: per level the outer array,
    // the two windows and the `1` (the second window from the counts), and the bottom `0`.
    let mut sliced = OwnedValue::Int(0);
    for _ in 0..40 {
        let pair = ArrayVec::from(vec![sliced, OwnedValue::Int(1)]);
        sliced = OwnedValue::Array(
            vec![
                OwnedValue::Array(pair.slice(0..2)),
                OwnedValue::Array(pair.slice(0..1)),
            ]
            .into(),
        );
    }
    assert_eq!(visits(&sliced), (false, gave_up, 4 * 40 + 1));
    // The literal placed after it, where the plain walk never gets to.
    let late = OwnedValue::Array(vec![sliced, nan()].into());
    assert_eq!(visits(&late), (true, gave_up, 1 + (4 * 40 + 1) + 1));
    // `[., .]` to depth 40: each level's two places share one storage, walked at the first
    // and answered from the memo at the second.
    let mut dag = OwnedValue::Int(0);
    for _ in 0..40 {
        dag = OwnedValue::Array(vec![dag.clone(), dag].into());
    }
    let late = OwnedValue::Array(vec![dag, nan()].into());
    assert_eq!(visits(&late), (true, gave_up, 1 + (2 * 40 + 1) + 1));
    // A window past the literal's element, answered by the plain walk.
    let pair = ArrayVec::from(vec![nan(), OwnedValue::Int(1)]);
    let windows = OwnedValue::Array(
        vec![
            OwnedValue::Array(pair.slice(1..2)),
            OwnedValue::Array(pair.slice(0..1)),
        ]
        .into(),
    );
    assert_eq!(visits(&windows), (true, 5, 0));
    let past = OwnedValue::Array(vec![OwnedValue::Array(pair.slice(1..2))].into());
    assert_eq!(visits(&past), (false, 3, 0));
    // The same windows past the plain walk's budget, so the memo walk answers them from the
    // block's running counts: a window starting past the literal does not reach it, though
    // the counts up to its length, and up to the block's end, do; one starting at it does.
    let padding = OwnedValue::Array(
        (0..NAN_LITERAL_PLAIN_VISITS as i64)
            .map(OwnedValue::Int)
            .collect::<Vec<_>>()
            .into(),
    );
    let block = ArrayVec::from(vec![nan(), OwnedValue::Int(1), OwnedValue::Int(2)]);
    let padded = |window: ArrayVec| {
        OwnedValue::Array(vec![padding.clone(), OwnedValue::Array(window)].into())
    };
    // The top, the padding and its elements, the window, and the block's three elements.
    let memo = 1 + (1 + NAN_LITERAL_PLAIN_VISITS as u64) + 1 + 3;
    assert_eq!(visits(&padded(block.slice(1..2))), (false, gave_up, memo));
    assert_eq!(visits(&padded(block.slice(1..3))), (false, gave_up, memo));
    assert_eq!(visits(&padded(block.slice(0..2))), (true, gave_up, memo));
}

/// #7287: `parse_i64_exact` is `str::parse::<i64>().ok()` over every spelling a number funnel
/// hands it: signs, leading zeros, the `i64` bounds and one past them, fractions, exponents,
/// YAML's spelled integers (`0x1f`, `0o17`, `1_000`, `+5`), the non-finite words and stray
/// bytes, plus every string of up to three bytes over a small alphabet.
#[test]
fn parse_i64_exact_matches_from_str() {
    let fixed = [
        "",
        "+",
        "-",
        "0",
        "-0",
        "+0",
        "00",
        "007",
        "-007",
        "1",
        "-1",
        "+1",
        "42",
        "9223372036854775807",
        "-9223372036854775808",
        "9223372036854775808",
        "-9223372036854775809",
        "+9223372036854775807",
        "99999999999999999999",
        "18446744073709551616",
        "0000000000000000000000000001",
        "1.0",
        "1.",
        ".5",
        "-.5",
        "3.141593",
        "1e2",
        "1E2",
        "1e+2",
        "-1e-2",
        "1_000",
        "0x1f",
        "0o17",
        "0b101",
        "+-5",
        "-+5",
        "--5",
        "++5",
        " 5",
        "5 ",
        "5\n",
        ".inf",
        "-.inf",
        ".nan",
        "nan",
        "inf",
        "Infinity",
        "1\u{0663}",
        "١",
        "12a",
        "a12",
    ];
    for s in fixed {
        assert_eq!(super::parse_i64_exact(s), s.parse::<i64>().ok(), "{s:?}");
    }
    let alphabet = ['0', '1', '9', '-', '+', '.', 'e', 'x', '_', ' '];
    let mut checked = 0usize;
    for a in alphabet {
        for b in alphabet {
            for c in alphabet {
                for s in [a.to_string(), format!("{a}{b}"), format!("{a}{b}{c}")] {
                    assert_eq!(super::parse_i64_exact(&s), s.parse::<i64>().ok(), "{s:?}");
                    checked += 1;
                }
            }
        }
    }
    assert_eq!(checked, 3000);
}

use super::*;

/// #7453: a negated literal's repr is the parse of its negated spelling,
/// and a decimal zero negates to positive zero whatever its sign.
#[test]
fn negated_literal_repr_matches_its_spelling_7453() {
    for text in [
        "1",
        "-1",
        "0",
        "-0",
        "00",
        "1.500",
        "-1.500",
        "1e-400",
        "-1e-400",
        "0.0",
        "-0.0",
        "0e5",
        "007",
        "9007199254740993",
        "-9223372036854775808",
        "9223372036854775807",
        // #7725: 2^63 is a `Float` whose negation is spelled `i64::MIN`.
        "9223372036854775808",
        "0009223372036854775808",
        "9223372036854775809",
        "-9223372036854775809",
        "9223372036854775808.0",
        "9.223372036854775808e18",
        "18446744073709551616",
        "1e1000",
        "-1E1000",
    ] {
        let repr = parse_i64_or_f64_in::<JqSemantics>(text).unwrap();
        let (negated, spelled) = jq_negated_literal(repr, text).unwrap();
        assert_eq!(
            Some(negated),
            parse_i64_or_f64_in::<JqSemantics>(&spelled),
            "{text}"
        );
        let zero = literal_rounds_to_zero(literal_magnitude(text));
        if zero {
            assert!(!spelled.starts_with('-'), "{text} -> {spelled}");
        } else {
            assert_ne!(
                spelled.starts_with('-'),
                text.starts_with('-'),
                "{text} -> {spelled}"
            );
        }
    }
    assert_eq!(
        jq_negated_literal(NumberRepr::Float(f64::NAN), "null"),
        None
    );
}

/// #2429/#3506: the subarray search counts overlapping matches, answers
/// `[]` (never `null`) for an empty needle, a miss, or a needle longer
/// than the haystack, and compares elements the way `==` does.
#[test]
fn subarray_indices_is_jvs_array_indexes_2429() {
    let arr = |v: &[i64]| -> Vec<OwnedValue> { v.iter().map(|n| OwnedValue::Int(*n)).collect() };
    let idx = |hay: &[OwnedValue], needle: &[OwnedValue]| {
        subarray_indices::<JqSemantics>(hay, needle).to_json()
    };
    assert_eq!(idx(&arr(&[1, 2, 1, 2]), &arr(&[1, 2])), "[0,2]");
    assert_eq!(idx(&arr(&[1, 1, 1]), &arr(&[1, 1])), "[0,1]");
    assert_eq!(idx(&arr(&[1, 2]), &arr(&[])), "[]");
    assert_eq!(idx(&arr(&[]), &arr(&[])), "[]");
    assert_eq!(idx(&arr(&[1, 2]), &arr(&[3])), "[]");
    assert_eq!(idx(&arr(&[1, 2]), &arr(&[1, 2, 3])), "[]");
    // Numeric equality, not representation: `2.0` matches `2`.
    assert_eq!(idx(&[OwnedValue::Float(2.0)], &arr(&[2])), "[0]");
    // Containers compare deeply; a NaN matches nothing, itself included.
    let nested = vec![OwnedValue::array_from(arr(&[1]))];
    assert_eq!(idx(&nested, &nested.clone()), "[0]");
    let nan = vec![OwnedValue::Float(f64::NAN)];
    assert_eq!(idx(&nan, &nan.clone()), "[]");
}

/// #3453: `index` and `rindex` read the first and last position, so the
/// positions come lazily and from either end.
#[test]
fn subarray_positions_run_from_both_ends_3453() {
    let arr = |v: &[i64]| -> Vec<OwnedValue> { v.iter().map(|n| OwnedValue::Int(*n)).collect() };
    let hay = arr(&[1, 1, 1, 2]);
    let needle = arr(&[1, 1]);
    let mut it = subarray_positions::<JqSemantics>(&hay, &needle);
    assert_eq!(it.next(), Some(0));
    assert_eq!(it.next_back(), Some(1));
    assert_eq!(it.next(), None);
    // No window to try: an empty needle, or one longer than the haystack.
    assert_eq!(subarray_positions::<JqSemantics>(&hay, &[]).next(), None);
    let long = arr(&[1, 1, 1, 2, 3]);
    assert_eq!(subarray_positions::<JqSemantics>(&hay, &long).next(), None);
    // A needle exactly the haystack's length has the single window `0`.
    assert_eq!(
        subarray_positions::<JqSemantics>(&hay, &hay).collect::<Vec<_>>(),
        [0]
    );
}

/// The promote-on-bind wrappers (#3191) cost nothing in layout: a
/// `SharableString` is exactly a `String` (the `Owned | Shared` tag
/// rides `String`'s capacity niche) and a `SharableLiteral` exactly a
/// `Box<str>` (the tag rides the thin `Rc`'s null niche). If either
/// grew, `OwnedValue` would grow with it -- `Rc<str>` for the spelling
/// would make it 40 -- and every element would pay.
#[test]
#[cfg(target_pointer_width = "64")]
fn sharable_scalars_are_the_size_of_what_they_replace_3191() {
    assert_eq!(
        core::mem::size_of::<SharableString>(),
        core::mem::size_of::<String>()
    );
    assert_eq!(
        core::mem::size_of::<SharableLiteral>(),
        core::mem::size_of::<Box<str>>()
    );
}

/// A string is inline until promoted, and has no identity to report
/// while it is: a clone is a copy, and `ptr_eq` is `false` even against
/// itself. Promotion makes every later clone the same storage.
#[test]
fn sharable_string_shares_only_once_promoted_3191() {
    let mut s = SharableString::from("abc");
    assert!(!s.is_shared());
    assert!(!s.ptr_eq(&s.clone()));
    assert!(!s.ptr_eq(&s));
    s.promote();
    assert!(s.is_shared());
    let t = s.clone();
    assert!(s.ptr_eq(&t));
    assert_eq!(s, t);
    // An equal string promoted separately is different storage -- jq's
    // two `"s"` literals are two `jv`s.
    let mut u = SharableString::from("abc");
    u.promote();
    assert!(!s.ptr_eq(&u));
    assert_eq!(s, u);
    // Promoting twice keeps the storage.
    let mut v = t.clone();
    v.promote();
    assert!(v.ptr_eq(&s));
}

/// A write through a shared handle copies once and leaves that handle
/// inline -- the written string is fresh storage, as `. + ""` is in jq
/// -- while the other handle keeps the original. A write through the
/// *last* handle copies nothing.
#[test]
fn sharable_string_write_unshares_3191() {
    use crate::jq::share_stats::{self, Kind};

    let mut s = SharableString::from("abc");
    s.promote();
    let held = s.clone();
    let ((), recorded) = share_stats::measure(|| s.push('d'));
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0.kind, Kind::StringCopy);
    assert_eq!(s, "abcd");
    assert_eq!(held, "abc");
    assert!(!s.is_shared());
    assert!(!s.ptr_eq(&held));

    let mut last = held;
    let ((), recorded) = share_stats::measure(|| last.push('!'));
    assert!(recorded.is_empty(), "{recorded:?}");
    assert_eq!(last, "abc!");
    assert!(!last.is_shared());
}

/// `into_string` moves when it can and copies (recorded) when another
/// handle still holds the storage.
#[test]
fn sharable_string_into_string_moves_unless_shared_3191() {
    use crate::jq::share_stats::{self, Kind};

    let (inline, recorded) = share_stats::measure(|| SharableString::from("a").into_string());
    assert_eq!(inline, "a");
    assert!(recorded.is_empty(), "{recorded:?}");

    let mut s = SharableString::from("b");
    s.promote();
    let (unique, recorded) = share_stats::measure(|| s.into_string());
    assert_eq!(unique, "b");
    assert!(recorded.is_empty(), "{recorded:?}");

    let mut s = SharableString::from("c");
    s.promote();
    let held = s.clone();
    let (copied, recorded) = share_stats::measure(|| String::from(s));
    assert_eq!(copied, "c");
    assert_eq!(recorded[0].0.kind, Kind::StringCopy);
    assert!(held.is_shared());
}

/// Promoting a heap-backed (`> INLINE_STRING_CAP`) `SharableString` moves its `String` into
/// `Rc<String>` (`TAG_SHARED_BUF`) without copying its bytes, so `into_string()` / `push_str()`
/// on a uniquely-owned handle reclaims the exact buffer and spare capacity in O(1) amortized
/// time (#7610, #8917).
#[test]
fn sharable_string_heap_promote_moves_without_copy_8917() {
    use crate::jq::share_stats::{self, Kind};

    let mut raw = String::with_capacity(256);
    raw.push_str("0123456789abcdefghijklmnopqrstuvwxyz");
    let orig_ptr = raw.as_ptr();
    let mut s = SharableString::from(raw);
    assert!(!s.is_shared());
    assert!(!s.is_aliased());
    assert_eq!(s.as_ptr(), orig_ptr);

    // Promote moves the existing String into Rc<String> with zero byte copy.
    s.promote();
    assert!(s.is_shared());
    assert!(!s.is_aliased());
    assert_eq!(s.as_ptr(), orig_ptr);

    // Second promote is a no-op preserving storage identity.
    let alias = s.clone();
    assert!(s.is_aliased());
    assert!(alias.is_aliased());
    assert!(s.ptr_eq(&alias));
    let mut alias2 = alias.clone();
    alias2.promote();
    assert!(alias2.ptr_eq(&s));
    assert_eq!(alias2.as_str(), s.as_str());

    // Distinct promoted long string and promoted inline string are never ptr_eq.
    let mut other_long = SharableString::from("0123456789abcdefghijklmnopqrstuvwxyz");
    other_long.promote();
    assert!(!s.ptr_eq(&other_long));
    let mut short_p = SharableString::from("short");
    short_p.promote();
    assert!(!s.ptr_eq(&short_p));
    assert!(!short_p.ptr_eq(&s));

    // Aliased into_string copies and records StringCopy.
    let (copied, recorded) = share_stats::measure(|| alias2.into_string());
    assert_eq!(copied, "0123456789abcdefghijklmnopqrstuvwxyz");
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0.kind, Kind::StringCopy);
    drop(alias);
    assert!(!s.is_aliased());

    // Unique push_str mutates the Rc<String> in place (keeping TAG_SHARED_BUF so repeated
    // push_str + promote / Dup cycles do zero Rc allocations), preserving the 256-byte buffer.
    let ((), recorded) = share_stats::measure(|| {
        s.push_str("!");
    });
    assert!(recorded.is_empty(), "{recorded:?}");
    assert!(s.is_shared());
    assert!(!s.is_aliased());
    assert_eq!(s.as_ptr(), orig_ptr);
    assert_eq!(s.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!");

    // Aliased push_str copies (recording StringCopy), unshares, and leaves the alias intact.
    let alias = s.clone();
    assert!(s.is_aliased());
    let ((), recorded) = share_stats::measure(|| s.push_str("?"));
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].0.kind, Kind::StringCopy);
    assert!(!s.is_shared());
    assert!(!s.ptr_eq(&alias));
    assert_eq!(s.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!?");
    assert_eq!(alias.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!");

    // Dropping `s` leaves `alias` uniquely owning the original 256-byte Rc<String>; another
    // push_str + promote reuses it in place and into_string reclaims its full capacity.
    let mut s = alias;
    assert!(!s.is_aliased());
    let ((), recorded) = share_stats::measure(|| {
        s.push_str("#");
        s.promote();
    });
    assert!(recorded.is_empty(), "{recorded:?}");
    assert!(s.is_shared());
    assert_eq!(s.as_ptr(), orig_ptr);
    assert_eq!(s.as_str(), "0123456789abcdefghijklmnopqrstuvwxyz!#");

    // Unique into_string moves the exact buffer and preserves its capacity.
    let (reclaimed, recorded) = share_stats::measure(|| s.into_string());
    assert!(recorded.is_empty(), "{recorded:?}");
    assert_eq!(reclaimed.as_ptr(), orig_ptr);
    assert!(reclaimed.capacity() >= 256);
}

/// Exercises `TAG_SHARED_BUF` (`0x81`) and `Heap` across every mutating operation,
/// reallocation past initial capacity, `FieldMap`/`ObjectMapOf` storage, and panic unwind
/// inside `with_mut_string` so Miri (Stacked Borrows and Tree Borrows) covers every path
/// (#8917).
#[test]
fn sharable_string_shared_buf_full_lifecycle_and_panic_safety_8917() {
    let mut s = SharableString::from("012345678901234567890123456789");
    s.promote();
    assert!(s.is_shared());
    assert!(!s.is_aliased());

    // Grow past initial capacity (forces Vec/String reallocation inside Rc<String>).
    for _ in 0..8 {
        s.push_str("abcdefghij0123456789");
    }
    s.push('!');
    assert!(s.is_shared());
    assert_eq!(s.len(), 30 + 160 + 1);

    // reserve, truncate, clear, and re-populate on unique 0x81.
    s.reserve(512);
    s.truncate(40);
    assert_eq!(s.len(), 40);
    assert!(s.is_shared());
    s.clear();
    assert_eq!(s.as_str(), "");
    assert!(s.is_shared());
    s.push_str("repopulated_beyond_inline_sso_capacity_24_bytes");
    assert!(s.is_shared());
    assert_eq!(
        s.as_str(),
        "repopulated_beyond_inline_sso_capacity_24_bytes"
    );

    // Aliased clear / truncate / reserve copy-on-write without touching the alias.
    let alias = s.clone();
    assert!(s.ptr_eq(&alias));
    s.truncate(11);
    assert!(!s.is_shared());
    assert!(!s.ptr_eq(&alias));
    assert_eq!(s.as_str(), "repopulated");
    assert_eq!(
        alias.as_str(),
        "repopulated_beyond_inline_sso_capacity_24_bytes"
    );
    drop(s);

    // Panic inside `with_mut_string` on unique `TAG_SHARED_BUF` restores the `Rc<String>`
    // cleanly with no leak or double-free.
    let mut panic_shared = alias;
    assert!(panic_shared.is_shared() && !panic_shared.is_aliased());
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        panic_shared.with_mut_string(|buf| {
            buf.push_str("_before_panic");
            panic!("intentional unwind on TAG_SHARED_BUF");
        });
    }));
    assert!(res.is_err());
    assert!(panic_shared.is_shared());
    assert_eq!(
        panic_shared.as_str(),
        "repopulated_beyond_inline_sso_capacity_24_bytes_before_panic"
    );

    // Panic inside `with_mut_string` on `Heap` restores `HeapStringParts` cleanly.
    let mut panic_heap = SharableString::from("heap_string_exceeding_23_byte_inline_limit");
    assert!(!panic_heap.is_shared());
    let res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        panic_heap.with_mut_string(|buf| {
            buf.push_str("_reallocated_payload_01234567890123456789");
            panic!("intentional unwind on Heap");
        });
    }));
    assert!(res.is_err());
    assert!(!panic_heap.is_shared());
    assert_eq!(
        panic_heap.as_str(),
        "heap_string_exceeding_23_byte_inline_limit_reallocated_payload_01234567890123456789"
    );

    // FieldMap / ObjectMapOf holding promoted `0x81` keys (`> 23B`) and values.
    let mut k1 = SharableString::from("long_object_key_one_exceeding_23_bytes");
    k1.promote();
    let mut k2 = SharableString::from("long_object_key_two_exceeding_23_bytes");
    k2.promote();
    let mut obj = ObjectMapOf::new();
    obj.insert_shared(k1.clone(), OwnedValue::String(panic_shared.clone()));
    obj.insert_shared(k2.clone(), OwnedValue::String(panic_heap));
    let mut obj2 = obj.clone();
    obj2.own_keys();
    assert_eq!(obj.len(), 2);
    assert_eq!(obj2.len(), 2);
    assert_eq!(
        obj.get(k1.as_str()),
        Some(&OwnedValue::String(panic_shared.clone()))
    );
    assert!(obj2.shift_remove(k1.as_str()).is_some());
    drop(obj2);
    drop(obj);
    assert_eq!(
        panic_shared.into_string(),
        "repopulated_beyond_inline_sso_capacity_24_bytes_before_panic"
    );
}

/// `SharableString` stands in for `String` wherever one was, so its
/// conversions, comparisons and borrows must all agree with `String`'s
/// -- promoted or not (#3191).
#[test]
fn sharable_string_stands_in_for_string_3191() {
    use core::borrow::Borrow;

    assert_eq!(SharableString::new(), "");
    assert_eq!(SharableString::default(), SharableString::from(""));

    let a = SharableString::from("a");
    let b = SharableString::from("b");
    assert_eq!(a.partial_cmp(&b), Some(core::cmp::Ordering::Less));
    assert_eq!(b.partial_cmp(&a), Some(core::cmp::Ordering::Greater));
    assert_eq!(a.partial_cmp(&a.clone()), Some(core::cmp::Ordering::Equal));

    let as_ref: &str = a.as_ref();
    assert_eq!(as_ref, "a");
    let borrowed: &str = Borrow::<str>::borrow(&a);
    assert_eq!(borrowed, "a");

    let owned = String::from("x");
    assert_eq!(SharableString::from(&owned), "x");
    assert_eq!(SharableString::from(Cow::Borrowed("y")), "y");
    assert_eq!(SharableString::from(Cow::<str>::Owned("z".into())), "z");
    assert_eq!(SharableString::from(Box::<str>::from("w")), "w");
    assert_eq!(SharableString::from('c'), "c");

    assert_eq!("a", a);
    assert_ne!("a", b);
    assert_eq!(*"a", a);
    assert_ne!(*"a", b);
    assert_eq!(a, *"a");
    assert_eq!(a, "a");
    let same = String::from("a");
    assert_eq!(a, same);
}

/// The number-spelling twin borrows as a `str` like the `Box<str>` it
/// replaced (#3191).
#[test]
fn sharable_literal_borrows_as_str_3191() {
    use core::borrow::Borrow;

    let l = SharableLiteral::from("1.0");
    let as_ref: &str = l.as_ref();
    assert_eq!(as_ref, "1.0");
    let borrowed: &str = Borrow::<str>::borrow(&l);
    assert_eq!(borrowed, "1.0");
}

/// The number-spelling twin: inline until promoted, one storage for
/// every clone after, and `into_boxed` copies only while shared.
#[test]
fn sharable_literal_shares_only_once_promoted_3191() {
    use crate::jq::share_stats::{self, Kind};

    let mut l = SharableLiteral::from("1.0");
    assert!(!l.is_shared());
    assert!(!l.ptr_eq(&l.clone()));
    l.promote();
    let m = l.clone();
    assert!(l.ptr_eq(&m));
    assert!(m.is_shared());
    assert_eq!(&*m, "1.0");
    assert_eq!(l, m);
    let (boxed, recorded) = share_stats::measure(|| Box::<str>::from(l));
    assert_eq!(&*boxed, "1.0");
    assert_eq!(recorded[0].0.kind, Kind::LiteralCopy);
    let (boxed, recorded) = share_stats::measure(|| m.into_boxed());
    assert_eq!(&*boxed, "1.0");
    assert!(recorded.is_empty(), "{recorded:?}");
}

/// `SharableLiteral` stores spellings up to 14 bytes inline and longer spellings in a
/// single thin heap allocation, while preserving identical value, `promote`/`ptr_eq`,
/// `Clone`, and `into_boxed` semantics across the inline/heap boundary.
#[test]
fn sharable_literal_inline_and_heap_boundary() {
    use crate::jq::share_stats::{self, Kind};

    let samples = [
        "",
        "0",
        "-123456.789",
        "12345678901234",  // exactly INLINE_LITERAL_CAP (14)
        "123456789012345", // INLINE_LITERAL_CAP + 1 (15) -> ThinBoxStr
        "0.1234567890123456789012345678901234567890",
        "−12345678901234", // multibyte UTF-8 (> 14 bytes)
    ];

    for &text in &samples {
        let from_str = SharableLiteral::from(text);
        let from_box = SharableLiteral::from(Box::<str>::from(text));
        let from_string = SharableLiteral::from(String::from(text));
        assert_eq!(&*from_str, text);
        assert_eq!(from_str, from_box);
        assert_eq!(from_str, from_string);
        assert_eq!(format!("{from_str}"), text);
        assert_eq!(format!("{from_str:?}"), format!("{text:?}"));
        assert!(!from_str.is_shared());
        assert!(!from_str.ptr_eq(&from_str.clone()));
        assert_eq!(
            matches!(*from_str.0, SharableLiteralInner::Inline { .. }),
            text.len() <= INLINE_LITERAL_CAP
        );

        // Unpromoted into_boxed yields the exact text without recording a shared copy.
        let (boxed, recorded) = share_stats::measure(|| from_box.into_boxed());
        assert_eq!(&*boxed, text);
        assert!(recorded.is_empty(), "{recorded:?}");

        // Promote from both Inline and Owned(ThinBoxStr) -> Shared.
        let mut promoted = from_str;
        promoted.promote();
        assert!(promoted.is_shared());
        let alias = promoted.clone();
        assert!(promoted.ptr_eq(&alias));
        assert_eq!(&*alias, text);

        // Second promote is a no-op and preserves identity.
        let mut alias2 = alias.clone();
        alias2.promote();
        assert!(alias2.ptr_eq(&promoted));
        drop(alias2);

        let (boxed, recorded) = share_stats::measure(|| promoted.into_boxed());
        assert_eq!(&*boxed, text);
        assert_eq!(recorded.len(), 1);
        assert_eq!(recorded[0].0.kind, Kind::LiteralCopy);

        let (boxed, recorded) = share_stats::measure(|| alias.into_boxed());
        assert_eq!(&*boxed, text);
        assert!(recorded.is_empty(), "{recorded:?}");
    }
}

/// `parse_i64_exact` fast path (<= 18 digits) and checked fallback (> 18 digits) agree
/// with `str::parse::<i64>()` across all boundary cases.
#[test]
fn parse_i64_exact_boundaries() {
    let cases = [
        "",
        "-",
        "+",
        "0",
        "-0",
        "+0",
        "42",
        "-42",
        "999999999999999999",
        "-999999999999999999",
        "+999999999999999999",
        "1000000000000000000",
        "-1000000000000000000",
        "9223372036854775807",
        "9223372036854775808",
        "-9223372036854775808",
        "-9223372036854775809",
        "00000000000000000042",
        "-00000000000000000042",
        "3.14",
        "1e5",
        "123abc",
    ];
    for s in cases {
        assert_eq!(parse_i64_exact(s), s.parse::<i64>().ok(), "input: {s:?}");
    }
}

/// `shares_storage_with` reads the promoted storage of a string and a
/// number spelling (#3191), and never answers `true` for storage a bind
/// did not promote, nor across kinds.
#[test]
fn shares_storage_with_reads_promoted_scalars_3191() {
    let inline = OwnedValue::string("s");
    assert!(!inline.shares_storage_with(&inline.clone()));

    let mut s = OwnedValue::string("s");
    let OwnedValue::String(inner) = &mut s else {
        unreachable!() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- built as a string on the line above (#3191)"
    };
    inner.promote();
    assert!(s.shares_storage_with(&s.clone()));
    assert!(!s.shares_storage_with(&OwnedValue::string("s")));

    let mut n = OwnedValue::NumberLiteral(NumberRepr::Int(5), "5".into());
    assert!(!n.shares_storage_with(&n.clone()));
    let OwnedValue::NumberLiteral(_, spelling) = &mut n else {
        unreachable!() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- built as a number literal on the line above (#3191)"
    };
    spelling.promote();
    assert!(n.shares_storage_with(&n.clone()));
    assert!(!n.shares_storage_with(&OwnedValue::Int(5)));
    assert!(!n.shares_storage_with(&s));
}

/// `jv_identical` (#5223) on every kind: computed numbers by their double's
/// bits, a literal never against a computed number, promoted scalars and
/// containers by storage, and `null`/booleans by kind and value.
#[test]
fn jv_identical_on_every_kind_5223() {
    let two = OwnedValue::Int(2);
    assert!(jv_identical(&two, &OwnedValue::Float(2.0)));
    assert!(!jv_identical(
        &OwnedValue::Float(0.0),
        &OwnedValue::Float(-0.0)
    ));
    assert!(!jv_identical(&two, &OwnedValue::Int(3)));

    let mut spelling = SharableLiteral::from("2");
    spelling.promote();
    let literal = OwnedValue::NumberLiteral(NumberRepr::Int(2), spelling);
    assert!(jv_identical(&literal, &literal.clone()));
    assert!(!jv_identical(&literal, &two));
    let twin = OwnedValue::NumberLiteral(NumberRepr::Int(2), "2".into());
    assert!(!jv_identical(&literal, &twin));

    let mut text = SharableString::from("s");
    text.promote();
    let text = OwnedValue::String(text);
    assert!(jv_identical(&text, &text.clone()));
    assert!(!jv_identical(&text, &OwnedValue::string("s")));

    let array = OwnedValue::Array(vec![OwnedValue::Null].into());
    assert!(jv_identical(&array, &array.clone()));
    assert!(!jv_identical(
        &array,
        &OwnedValue::Array(vec![OwnedValue::Null].into())
    ));

    assert!(jv_identical(&OwnedValue::Null, &OwnedValue::Null));
    assert!(jv_identical(
        &OwnedValue::Bool(true),
        &OwnedValue::Bool(true)
    ));
    assert!(!jv_identical(
        &OwnedValue::Bool(true),
        &OwnedValue::Bool(false)
    ));
    assert!(!jv_identical(&OwnedValue::Null, &OwnedValue::Bool(false)));
}

/// A promoted document gives each node one identity (#5223, D5.1): the
/// same node reached twice is identical, equal scalars from different
/// places are not, the containers keep their storage, and the document
/// prints exactly as before.
#[test]
fn promote_identities_gives_each_document_node_one_identity_5223() {
    let json = br#"{"a":"s","b":"s","c":1,"d":1,"e":[1.0,"s"]}"#;
    let index = crate::json::JsonIndex::build(json);
    let mut doc =
        crate::jq::eval_generic::to_owned::<crate::jq::JqSemantics, _>(&index.root(json).value())
            .expect("a valid document");
    let before = doc.to_json_jq_preserve();
    let e_storage = doc.as_object().expect("an object")["e"].clone();
    doc.promote_identities(true);
    assert_eq!(doc.to_json_jq_preserve(), before);

    let map = doc.as_object().expect("an object");
    for key in ["a", "c"] {
        assert!(jv_identical(&map[key], &map[key].clone()), "{key}");
    }
    assert!(!jv_identical(&map["a"], &map["b"]));
    assert!(!jv_identical(&map["c"], &map["d"]));
    assert!(!jv_identical(&map["c"], &OwnedValue::Int(1)));
    let items = map["e"].as_array().expect("an array");
    assert!(jv_identical(&items[0], &items[0].clone()));
    assert!(jv_identical(&items[1], &items[1].clone()));
    assert!(!jv_identical(&items[1], &map["a"]));
    // A clone taken before promotion shares the array's storage with the
    // tree, so `make_mut` copied it; the promoted tree has its own.
    assert!(!jv_identical(&map["e"], &e_storage));
}

/// #7401: every object's keys get storage of their own, and a key the
/// reader shared between sibling records (#7260) is split, so a key is
/// identical to itself and to nothing in another object.
#[test]
fn promote_identities_gives_each_objects_keys_their_own_storage_7401() {
    let mut doc = crate::jq::parse_plain(r#"[{"a":1,"b":2},{"a":3,"b":4}]"#).expect("plain");
    let records = doc.as_array().expect("an array");
    let key = |i: usize| {
        records[i]
            .as_object()
            .expect("an object")
            .key_at(0)
            .cloned()
    };
    let (first, second) = (key(0).expect("a key"), key(1).expect("a key"));
    assert!(first.ptr_eq(&second), "the reader shares a sibling's key");

    let before = doc.to_json_jq_preserve();
    doc.promote_identities(true);
    assert_eq!(doc.to_json_jq_preserve(), before);
    let records = doc.as_array().expect("an array");
    let keys: Vec<&SharableString> = records
        .iter()
        .flat_map(|r| r.as_object().expect("an object").iter_stored())
        .map(|(k, _)| k)
        .collect();
    assert_eq!(keys.len(), 4);
    for (i, a) in keys.iter().enumerate() {
        assert!(a.is_shared(), "key {i} has storage");
        assert!(a.ptr_eq(&(*a).clone()), "key {i} is itself");
        for (j, b) in keys.iter().enumerate().skip(i + 1) {
            assert!(!a.ptr_eq(b), "keys {i} and {j} are distinct");
        }
    }
}

/// #3000: the whole point of [`ObjectMap`] is that `OwnedValue` stops
/// paying `IndexMap`'s 72 inline bytes on *every* value. Pinned so a
/// future variant that reintroduces a wide payload can't silently undo
/// it -- every `Vec<OwnedValue>` element, every map entry and every
/// bare `Null` costs this.
///
/// 32 is `NumberLiteral(NumberRepr, SharableLiteral)` -- 16 + 16 (the
/// spelling is a `Box<str>`'s size, #3191) -- with the
/// discriminant packed into `NumberRepr`'s own niche; holding the object
/// map behind a pointer is what demotes `Object` from widest arm to 8
/// bytes (16 since #1344 added the side list for a repeated key's earlier
/// entries, still under `NumberLiteral`'s 32). #2999 put `Array` behind a pointer as well (24 -> 8), which
/// changes nothing here -- `NumberLiteral` was already the widest arm --
/// and is asserted so the shape stays documented; #6659 added the window's
/// start and length (8 -> 24), still no wider than `String`'s payload.
/// Same 64-bit gate as the crate's other exact-size pins (`EvalError`,
/// `Expr`): 32-bit targets shrink the pointer-sized fields.
#[test]
#[cfg(target_pointer_width = "64")]
fn owned_value_is_32_bytes_because_its_containers_are_one_pointer_3000() {
    assert_eq!(
        core::mem::size_of::<OwnedValue>(),
        32,
        "size_of::<OwnedValue>() moved -- every array element, object entry and \
             scalar pays this. See #3000 before re-pinning."
    );
    // The map pointer and the repeated-key side list's (#1344): the side
    // list is in the handle, not the map's heap block, so an object that
    // repeats no key allocates exactly what it did before.
    assert_eq!(
        core::mem::size_of::<ObjectMap>(),
        2 * core::mem::size_of::<usize>(),
        "ObjectMap must stay two pointers wide -- narrow enough that Object is not \
             OwnedValue's widest arm again, and with the map as the only heap block"
    );
    // The storage pointer and the window's start and length (#6659, ADR-0029): three words,
    // the width of `String`'s payload (`SharableString`, 24), which already sits beside
    // `NumberRepr`'s niche, so the window costs `OwnedValue` nothing (the 32 above).
    assert_eq!(
        core::mem::size_of::<ArrayVec>(),
        3 * core::mem::size_of::<usize>(),
        "ArrayVec must stay a pointer and a window wide (#2999, #6659)"
    );
}

/// [`ObjectMap`] exists to be invisible: every way the 500-odd
/// `OwnedValue::Object(..)` sites read or build the map has to keep
/// working through the wrapper. One test per conversion/iteration impl,
/// since each is the only thing standing between a call site and a
/// compile error.
#[test]
fn object_map_is_transparent_to_its_callers_3000() {
    // From<IndexMap> / Deref (read side).
    let map = ObjectMap::from(IndexMap::from([
        ("a".to_string(), OwnedValue::Int(1)),
        ("b".to_string(), OwnedValue::Int(2)),
    ]));
    assert_eq!(map.len(), 2);
    assert_eq!(map.get("a"), Some(&OwnedValue::Int(1)));

    // DerefMut (write side) and Extend.
    let mut map = map;
    map.insert("c".to_string(), OwnedValue::Int(3));
    map.extend([("d".to_string(), OwnedValue::Int(4))]);
    assert_eq!(map.len(), 4);
    if let Some(v) = map.get_mut("a") {
        *v = OwnedValue::Int(10);
    }

    // IntoIterator for &ObjectMap and &mut ObjectMap.
    let keys: Vec<&str> = (&map).into_iter().map(|(k, _)| k).collect();
    assert_eq!(keys, ["a", "b", "c", "d"]);
    for (_, v) in &mut map {
        *v = OwnedValue::Int(0);
    }

    // IntoIterator for ObjectMap (owned) and FromIterator.
    let rebuilt: ObjectMap = map.clone().into_iter().collect();
    assert_eq!(rebuilt, map);

    // Round-trip back out to a bare IndexMap, both spellings.
    let plain: IndexMap<String, OwnedValue> = rebuilt.clone().into();
    assert_eq!(plain.len(), 4);
    assert_eq!(rebuilt.into_index_map(), plain);

    // `Debug` is transparent: the wrapper must not show up in `{:?}`
    // output that a downstream caller prints (it did not exist before
    // #3000, so printing it would be a change in observable behaviour).
    let one = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
    assert_eq!(
        alloc::format!("{one:?}"),
        r#"Object({"a": Int(1)})"#,
        "ObjectMap must not appear in an OwnedValue's Debug output"
    );

    // Constructors.
    assert!(ObjectMap::new().is_empty());
    assert!(ObjectMap::default().is_empty());
    let sized = ObjectMap::with_capacity(8);
    assert!(sized.is_empty());
    assert!(sized.capacity() >= 8);
}

/// `as_object` returns the bare collapsed view, a `&FieldMap` since #7260
/// (a `&IndexMap` before it, #3000's promise that the boxing does not show
/// in the signature). `as_object_mut` returns `&mut ObjectMap` since #1344
/// so the shadow-aware mutators are reachable, and an `&mut FieldMap`
/// annotation still compiles by deref coercion -- which is what the `let`
/// below exercises.
/// #7260 + inline SSO: every `to_entries` entry holds inline `"key"` and `"value"` strings
/// with zero heap allocation and zero refcount traffic.
#[test]
fn entries_share_their_two_keys_7260() {
    let a = OwnedValue::entry(OwnedValue::Int(0), OwnedValue::Null);
    let b = OwnedValue::entry(OwnedValue::string("k"), OwnedValue::Bool(true));
    assert_eq!(b.to_json(), r#"{"key":"k","value":true}"#);
    let (a, b) = (a.as_object().unwrap(), b.as_object().unwrap());
    assert_eq!(a.key_at(0).unwrap().as_str(), "key");
    assert_eq!(a.key_at(1).unwrap().as_str(), "value");
    assert_eq!(b.key_at(0).unwrap().as_str(), "key");
    assert_eq!(b.key_at(1).unwrap().as_str(), "value");
    for pos in 0..2 {
        assert!(SharableString::is_inline_tag(a.key_at(pos).unwrap().tag()));
        assert!(SharableString::is_inline_tag(b.key_at(pos).unwrap().tag()));
    }
}

#[test]
fn sharable_string_inline_sso_boundaries_and_mutations() {
    // Inline boundary: 0..=INLINE_STRING_CAP live inline; INLINE_STRING_CAP+1 spills to heap.
    for len in [0, 1, 7, 11, 15, 22, 23, 24, 25, 64] {
        let text = "a".repeat(len);
        let s = SharableString::from(text.as_str());
        assert_eq!(s.as_str(), text.as_str());
        assert_eq!(
            SharableString::is_inline_tag(s.tag()),
            len <= INLINE_STRING_CAP
        );
        assert!(!s.is_shared());
        assert!(!s.is_aliased());
        let cloned = s.clone();
        assert_eq!(cloned.as_str(), text.as_str());
        assert_eq!(
            SharableString::is_inline_tag(cloned.tag()),
            len <= INLINE_STRING_CAP
        );
        assert_eq!(s.into_string(), text);
    }

    // Inline push / push_str / truncate / clear / reserve transitions.
    let mut s = SharableString::new();
    assert!(SharableString::is_inline_tag(s.tag()));
    s.push_str("hello");
    s.push(' ');
    s.push_str("world");
    assert_eq!(s.as_str(), "hello world");
    assert_eq!(
        SharableString::is_inline_tag(s.tag()),
        11 <= INLINE_STRING_CAP
    );
    s.truncate(5);
    assert_eq!(s.as_str(), "hello");
    s.push_str(&"x".repeat(INLINE_STRING_CAP));
    assert!(SharableString::is_heap_tag(s.tag()));
    assert_eq!(s.len(), 5 + INLINE_STRING_CAP);
    s.clear();
    assert_eq!(s.as_str(), "");

    // Multibyte UTF-8 inline & From<char>.
    let ch_s = SharableString::from('🦀');
    assert!(SharableString::is_inline_tag(ch_s.tag()));
    assert_eq!(ch_s.as_str(), "🦀");

    // Promote from inline and from heap, then mutate unique vs aliased.
    let mut short_p = SharableString::from("short");
    short_p.promote();
    assert!(short_p.is_shared());
    let short_c = short_p.clone();
    assert!(short_p.ptr_eq(&short_c));
    assert!(short_p.is_aliased());
    short_p.push_str("!");
    assert!(!short_p.is_shared());
    assert_eq!(short_p.as_str(), "short!");
    assert_eq!(short_c.as_str(), "short");
    assert!(!short_c.is_aliased());
}

#[test]
fn sharable_string_time_mark_inline_shared_promote_and_mutations_9315() {
    use core::hash::{Hash, Hasher};

    fn hash_of(s: &SharableString) -> u64 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        s.hash(&mut h);
        h.finish()
    }

    assert_eq!(
        core::mem::size_of::<SharableString>(),
        core::mem::size_of::<String>()
    );
    #[cfg(target_pointer_width = "64")]
    assert_eq!(core::mem::size_of::<OwnedValue>(), 32);
    assert_eq!(TimeMark::default(), TimeMark::Unknown);
    assert_eq!(
        format!(
            "{:?}{:?}{:?}",
            TimeMark::Unknown,
            TimeMark::Date,
            TimeMark::Text
        ),
        "UnknownDateText"
    );

    // Inline strings (0..=INLINE_STRING_CAP) keep Date/Text marks inline with zero heap allocation.
    for len in [0, 1, 10, INLINE_STRING_CAP - 1, INLINE_STRING_CAP] {
        let raw = "2001-12-14T10:00:00Z123"[..len].to_string();
        let unmarked = SharableString::from(raw.as_str());
        assert_eq!(unmarked.time_mark(), TimeMark::Unknown);
        assert!(SharableString::is_inline_tag(unmarked.tag()));

        let date = unmarked.clone().with_time_mark(TimeMark::Date);
        assert_eq!(date.as_str(), raw.as_str());
        assert_eq!(date.time_mark(), TimeMark::Date);
        assert!(SharableString::is_inline_tag(date.tag()));
        assert!(!date.is_shared());

        let text = unmarked.clone().with_time_mark(TimeMark::Text);
        assert_eq!(text.as_str(), raw.as_str());
        assert_eq!(text.time_mark(), TimeMark::Text);
        assert!(SharableString::is_inline_tag(text.tag()));
        assert!(!text.is_shared());

        // Equality, ordering, and hashing ignore the mark.
        assert_eq!(date, text);
        assert_eq!(date, unmarked);
        assert_eq!(date.cmp(&text), core::cmp::Ordering::Equal);
        assert_eq!(hash_of(&date), hash_of(&text));
        assert_eq!(hash_of(&date), hash_of(&unmarked));

        // Clone preserves the inline mark; Unknown leaves it unchanged.
        let date_clone = date.clone();
        assert_eq!(date_clone.time_mark(), TimeMark::Date);
        assert_eq!(
            date_clone.with_time_mark(TimeMark::Unknown).time_mark(),
            TimeMark::Date
        );

        // Re-marking inline switches the mark in place without promoting.
        let remark = date.clone().with_time_mark(TimeMark::Text);
        assert_eq!(remark.time_mark(), TimeMark::Text);
        assert!(!remark.is_shared());

        // promote() carries the mark into TAG_SHARED's tag_word and preserves it on clone.
        let mut promoted = date.clone();
        promoted.promote();
        assert!(promoted.is_shared());
        assert_eq!(promoted.time_mark(), TimeMark::Date);
        assert_eq!(promoted.as_str(), raw.as_str());
        let promoted_clone = promoted.clone();
        assert!(promoted.ptr_eq(&promoted_clone));
        assert_eq!(promoted_clone.time_mark(), TimeMark::Date);

        // Re-marking a shared string with the same mark preserves ptr_eq identity.
        let same_mark = promoted_clone.with_time_mark(TimeMark::Date);
        assert!(promoted.ptr_eq(&same_mark));
        assert_eq!(same_mark.time_mark(), TimeMark::Date);

        // Re-marking a shared string with a different mark allocates a fresh Rc<str> without
        // disturbing the original aliased handle.
        let diff_mark = same_mark.with_time_mark(TimeMark::Text);
        assert!(!promoted.ptr_eq(&diff_mark));
        assert_eq!(diff_mark.time_mark(), TimeMark::Text);
        assert_eq!(promoted.time_mark(), TimeMark::Date);
    }

    // Heap-backed string with len <= INLINE_STRING_CAP moves inline when marked.
    let heap_short = SharableString::from(String::from("2001-12-14"));
    assert!(SharableString::is_heap_tag(heap_short.tag()));
    assert_eq!(heap_short.time_mark(), TimeMark::Unknown);
    let inline_marked = heap_short.with_time_mark(TimeMark::Date);
    assert!(SharableString::is_inline_tag(inline_marked.tag()));
    assert!(!inline_marked.is_shared());
    assert_eq!(inline_marked.time_mark(), TimeMark::Date);
    assert_eq!(inline_marked.as_str(), "2001-12-14");

    // Longer strings (> INLINE_STRING_CAP, e.g. 25-byte RFC 3339 timestamp with offset) live in
    // TAG_SHARED (`Rc<str>`), carrying the mark in the low byte of `tag_word`.
    let long_ts = "2001-12-14T09:30:00-05:00";
    assert!(long_ts.len() > INLINE_STRING_CAP);
    let long_unmarked = SharableString::from(long_ts);
    assert!(SharableString::is_heap_tag(long_unmarked.tag()));
    assert_eq!(long_unmarked.time_mark(), TimeMark::Unknown);

    let long_date = long_unmarked.clone().with_time_mark(TimeMark::Date);
    assert!(long_date.is_shared());
    assert_eq!(long_date.time_mark(), TimeMark::Date);
    assert_eq!(long_date.as_str(), long_ts);

    let long_text = long_unmarked.clone().with_time_mark(TimeMark::Text);
    assert!(long_text.is_shared());
    assert_eq!(long_text.time_mark(), TimeMark::Text);
    assert_eq!(long_date, long_text);
    assert_eq!(hash_of(&long_date), hash_of(&long_text));

    // promote() on an already-marked long string is a no-op that keeps identity and mark.
    let mut long_p = long_date.clone();
    long_p.promote();
    assert!(long_p.ptr_eq(&long_date));
    assert_eq!(long_p.time_mark(), TimeMark::Date);

    // Promoted unmarked inline (TAG_SHARED, mark=0) and promoted heap (TAG_SHARED_BUF) report
    // Unknown, can be marked, and inline reserve stays within capacity.
    let mut u_inline = SharableString::from("hello");
    u_inline.reserve(2);
    u_inline.promote();
    assert_eq!(u_inline.time_mark(), TimeMark::Unknown);
    assert_eq!(
        u_inline.with_time_mark(TimeMark::Date).time_mark(),
        TimeMark::Date
    );
    let mut u_buf = long_unmarked.clone();
    u_buf.promote();
    assert_eq!(u_buf.time_mark(), TimeMark::Unknown);
    assert_eq!(
        u_buf.with_time_mark(TimeMark::Text).time_mark(),
        TimeMark::Text
    );

    // Mutators drop the mark on both short (inline) and long (TAG_SHARED) strings.
    let short_mark = |m| SharableString::from("2001-12-14").with_time_mark(m);
    let check_drop = |s: SharableString, exp: &str| {
        assert_eq!(s.as_str(), exp);
        assert_eq!(s.time_mark(), TimeMark::Unknown);
    };
    let mut s = short_mark(TimeMark::Date);
    s.push('!');
    check_drop(s, "2001-12-14!");
    let mut s = short_mark(TimeMark::Date);
    s.push_str("");
    check_drop(s, "2001-12-14");
    let mut s = short_mark(TimeMark::Text);
    s.push_str(&"x".repeat(INLINE_STRING_CAP));
    assert_eq!(s.time_mark(), TimeMark::Unknown);
    let mut s = short_mark(TimeMark::Date);
    s.truncate(4);
    check_drop(s, "2001");
    let mut s = short_mark(TimeMark::Date);
    s.truncate(100);
    check_drop(s, "2001-12-14");
    let mut s = short_mark(TimeMark::Text);
    s.clear();
    check_drop(s, "");
    let mut s = short_mark(TimeMark::Date);
    s.with_mut_string(|b| b.push('Z'));
    check_drop(s, "2001-12-14Z");
    let mut long_mut = long_date.clone();
    long_mut.push_str("x");
    assert_eq!(long_mut.time_mark(), TimeMark::Unknown);
    assert_eq!(long_date.time_mark(), TimeMark::Date);
    let mut long_trunc = long_text.clone();
    long_trunc.truncate(10);
    check_drop(long_trunc, "2001-12-14");
    assert_eq!(long_text.time_mark(), TimeMark::Text);
    let owned_short = SharableString::from(short_mark(TimeMark::Date).into_string());
    check_drop(owned_short, "2001-12-14");
    let owned_long = SharableString::from(long_date.into_string());
    check_drop(owned_long, long_ts);
}

#[test]
fn as_object_accessors_still_hand_out_a_bare_field_map_3000() {
    let mut value = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
    let read: &FieldMap<OwnedValue> = value.as_object().unwrap();
    assert_eq!(read.len(), 1);
    let write: &mut FieldMap<OwnedValue> = value.as_object_mut().unwrap();
    write.insert("b".to_string(), OwnedValue::Int(2));
    assert_eq!(value.as_object().unwrap().len(), 2);
    assert!(OwnedValue::Int(1).as_object().is_none());
    assert!(OwnedValue::Int(1).as_object_mut().is_none());
}

/// The array handle inside a value this test built as an array, to read
/// its sharing state.
fn as_array_vec(value: &OwnedValue) -> &ArrayVec {
    match value {
        OwnedValue::Array(items) => items,
        other => panic!("built as an array: {other:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- every caller built the value as an array (#2999)"
    }
}

/// [`ArrayVec`] exists to be invisible in the same way (#2999): one
/// assertion per conversion/iteration impl, since each is the only thing
/// standing between a call site and a compile error.
#[test]
fn array_vec_is_transparent_to_its_callers_2999() {
    // From<Vec> / Deref (read side).
    let items = ArrayVec::from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0], OwnedValue::Int(1));
    assert_eq!(items.first(), Some(&OwnedValue::Int(1)));

    // make_vec (a write that changes the length), DerefMut (one that
    // keeps it) and Extend.
    let mut items = items;
    items.make_vec().push(OwnedValue::Int(3));
    items.extend([OwnedValue::Int(4)]);
    assert_eq!(items.len(), 4);
    if let Some(v) = items.get_mut(0) {
        *v = OwnedValue::Int(10);
    }

    // IntoIterator for &ArrayVec and &mut ArrayVec.
    let seen: Vec<&OwnedValue> = (&items).into_iter().collect();
    assert_eq!(seen.len(), 4);
    for v in &mut items {
        *v = OwnedValue::Int(0);
    }
    assert!(items.iter().all(|v| *v == OwnedValue::Int(0)));

    // IntoIterator for ArrayVec (owned) and FromIterator.
    let rebuilt: ArrayVec = items.clone().into_iter().collect();
    assert_eq!(rebuilt, items);

    // Equal to the bare Vec it wraps, in both directions, and round-trips
    // back out to one, both spellings.
    let plain: Vec<OwnedValue> = rebuilt.clone().into();
    assert_eq!(rebuilt, plain);
    assert_eq!(plain, rebuilt);
    assert_eq!(rebuilt.into_vec(), plain);

    // `Debug` is transparent (see `object_map_is_transparent_to_its_callers_3000`).
    let one = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
    assert_eq!(
        alloc::format!("{one:?}"),
        "Array([Int(1)])",
        "ArrayVec must not appear in an OwnedValue's Debug output"
    );

    // Constructors.
    assert!(ArrayVec::new().is_empty());
    assert!(ArrayVec::default().is_empty());
    let mut sized = ArrayVec::with_capacity(8);
    assert!(sized.is_empty());
    assert!(sized.make_vec().capacity() >= 8);
}

/// `as_array` hands out the elements and `as_array_mut` a guard with the
/// `Vec` methods an array write needs (#2999's public-API promise,
/// narrowed by #6659's window to a slice on the read side, and by #7260's
/// one-block storage to `Vec`-like methods on the write side).
#[test]
fn as_array_accessors_hand_out_the_elements_and_the_vec_6659() {
    let mut value = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
    let read: &[OwnedValue] = value.as_array().unwrap();
    assert_eq!(read.len(), 1);
    let mut write = value.as_array_mut().unwrap();
    write.push(OwnedValue::Int(2));
    drop(write);
    assert_eq!(value.as_array().unwrap().len(), 2);
    assert!(OwnedValue::Null.as_array().is_none());
    assert!(OwnedValue::Null.as_array_mut().is_none());
}

/// The mechanism (#2999): a clone shares storage until one side writes,
/// the write copies exactly once and leaves the other handle untouched,
/// and `share_stats` names the line that copied.
#[test]
fn clone_shares_storage_until_the_first_write_2999() {
    use crate::jq::share_stats::{self, Kind};

    let original = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]);
    let (mut copy, recorded) = share_stats::measure(|| original.clone());
    assert!(recorded.is_empty(), "a clone copies nothing: {recorded:?}");
    let items = as_array_vec(&copy);
    assert!(items.is_shared());

    let ((), recorded) = share_stats::measure(|| {
        copy.as_array_mut().unwrap().push(OwnedValue::Int(3));
    });
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    let (site, n) = recorded[0];
    assert_eq!((site.kind, n), (Kind::ArrayMakeMut, 1));
    assert_eq!(
        site.file,
        file!(),
        "attributed to as_array_mut's caller, not to the wrapper: {site:?}"
    );
    assert_eq!(
        original.as_array().unwrap().len(),
        2,
        "the other handle is untouched"
    );
    assert_eq!(copy.as_array().unwrap().len(), 3);
    let items = as_array_vec(&copy);
    assert!(!items.is_shared(), "the write left both handles unique");

    // A second write through the now-unique handle copies nothing.
    let ((), recorded) = share_stats::measure(|| {
        copy.as_array_mut().unwrap().push(OwnedValue::Int(4));
    });
    assert!(recorded.is_empty(), "{recorded:?}");

    // Same contract for objects.
    let original = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
    let mut copy = original.clone();
    let ((), recorded) = share_stats::measure(|| {
        copy.as_object_mut()
            .unwrap()
            .insert("b".to_string(), OwnedValue::Int(2));
    });
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].0.kind, Kind::ObjectMakeMut);
    assert_eq!(original.as_object().unwrap().len(), 1);
    assert_eq!(copy.as_object().unwrap().len(), 2);
}

/// Consuming a container by value moves when the handle is unique and
/// copies when it is shared -- the by-value-destructure class the audit
/// exists to list.
#[test]
fn by_value_consumption_moves_when_unique_and_copies_when_shared_2999() {
    use crate::jq::share_stats::{self, Kind};

    let unique = ArrayVec::from(vec![OwnedValue::Int(1)]);
    let (_, recorded) = share_stats::measure(|| unique.into_vec());
    assert!(recorded.is_empty(), "{recorded:?}");

    let shared = ArrayVec::from(vec![OwnedValue::Int(1)]);
    let keep = shared.clone();
    let (v, recorded) = share_stats::measure(|| shared.into_iter().collect::<Vec<_>>());
    assert_eq!(v.len(), 1);
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].0.kind, Kind::ArrayUnwrap);
    assert_eq!(keep.len(), 1, "the surviving handle still reads");

    // The shared iterator walks from either end and the two ends meet
    // exactly once, the same contract `vec::IntoIter` gives the owned
    // arm -- `.into_iter().rev()` over an array payload compiled before
    // #2999 and must keep doing so.
    let shared = ArrayVec::from((1..=4).map(OwnedValue::Int).collect::<Vec<_>>());
    let _keep = shared.clone();
    let mut both_ends = shared.clone().into_iter();
    assert_eq!(both_ends.len(), 4);
    assert_eq!(both_ends.next(), Some(OwnedValue::Int(1)));
    assert_eq!(both_ends.next_back(), Some(OwnedValue::Int(4)));
    assert_eq!(both_ends.len(), 2);
    assert_eq!(both_ends.next_back(), Some(OwnedValue::Int(3)));
    assert_eq!(both_ends.next(), Some(OwnedValue::Int(2)));
    assert_eq!(both_ends.next(), None);
    assert_eq!(both_ends.next_back(), None);
    assert_eq!(both_ends.len(), 0);
    let reversed: Vec<OwnedValue> = shared.into_iter().rev().collect();
    assert_eq!(
        reversed,
        (1..=4).rev().map(OwnedValue::Int).collect::<Vec<_>>()
    );
    // And the owned arm, for the same `.rev()`.
    let unique = ArrayVec::from((1..=2).map(OwnedValue::Int).collect::<Vec<_>>());
    let reversed: Vec<OwnedValue> = unique.into_iter().rev().collect();
    assert_eq!(reversed, vec![OwnedValue::Int(2), OwnedValue::Int(1)]);

    let map = ObjectMap::from(IndexMap::from([("a".to_string(), OwnedValue::Int(1))]));
    let keep = map.clone();
    let (m, recorded) = share_stats::measure(|| map.into_index_map());
    assert_eq!(m.len(), 1);
    assert_eq!(recorded.len(), 1, "{recorded:?}");
    assert_eq!(recorded[0].0.kind, Kind::ObjectUnwrap);
    assert_eq!(keep.len(), 1);

    // Same both-ends contract for a shared map.
    let map = ObjectMap::from(IndexMap::from([
        ("a".to_string(), OwnedValue::Int(1)),
        ("b".to_string(), OwnedValue::Int(2)),
        ("c".to_string(), OwnedValue::Int(3)),
    ]));
    let _keep = map.clone();
    let mut both_ends = map.clone().into_iter();
    assert_eq!(both_ends.len(), 3);
    assert_eq!(both_ends.next_back().map(|(k, _)| k).as_deref(), Some("c"));
    assert_eq!(both_ends.next().map(|(k, _)| k).as_deref(), Some("a"));
    assert_eq!(both_ends.next().map(|(k, _)| k).as_deref(), Some("b"));
    assert_eq!(both_ends.len(), 0);
    assert!(both_ends.next().is_none());
    assert!(both_ends.next_back().is_none());
    let keys: Vec<String> = map.into_iter().rev().map(|(k, _)| k).collect();
    assert_eq!(keys, ["c", "b", "a"]);
    let unique = ObjectMap::from(IndexMap::from([
        ("a".to_string(), OwnedValue::Int(1)),
        ("b".to_string(), OwnedValue::Int(2)),
    ]));
    let keys: Vec<String> = unique.into_iter().rev().map(|(k, _)| k).collect();
    assert_eq!(keys, ["b", "a"]);
}

/// A write copies the *spine* it goes through, not the tree: writing one
/// element's field of a shared array of objects copies the array (its
/// element handles, not the elements) and that one object. Every other
/// object stays one allocation shared by both documents.
#[test]
fn a_write_copies_only_the_spine_it_goes_through_2999() {
    use crate::jq::share_stats::{self, Kind};

    let doc = OwnedValue::array_from(
        (0..100)
            .map(|i| OwnedValue::object_from([("a".to_string(), OwnedValue::Int(i))]))
            .collect(),
    );
    let mut written = doc.clone();
    let ((), recorded) = share_stats::measure(|| {
        let mut items = written.as_array_mut().unwrap();
        let first = items[0].as_object_mut().unwrap();
        first.insert("a".to_string(), OwnedValue::Int(-1));
    });
    let kinds: Vec<_> = recorded.iter().map(|(s, n)| (s.kind, *n)).collect();
    assert_eq!(kinds, [(Kind::ArrayMakeMut, 1), (Kind::ObjectMakeMut, 1)]);
    assert_eq!(
        doc.as_array().unwrap()[0].as_object().unwrap()["a"],
        OwnedValue::Int(0)
    );
    assert_eq!(
        written.as_array().unwrap()[0].as_object().unwrap()["a"],
        OwnedValue::Int(-1)
    );
    for (a, b) in doc
        .as_array()
        .unwrap()
        .iter()
        .zip(written.as_array().unwrap().iter())
        .skip(1)
    {
        let (OwnedValue::Object(a), OwnedValue::Object(b)) = (a, b) else {
            unreachable!() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the value was built as this container a few lines above (#2999)"
        };
        assert!(a.is_shared() && b.is_shared());
        assert_eq!(a, b);
    }
}

/// #1171: a leading-dot number literal (with or without a `-` sign)
/// must preserve its own source spelling as a `NumberLiteral`, not
/// degrade to a plain lossy `Float` -- direct unit coverage of both
/// `has_leading_dot` branches `from_number_bytes` relies on (no sign
/// for `.5`, a `-` sign for `-.5`), complementing the CLI-level
/// regression tests.
#[test]
fn test_from_number_bytes_preserves_leading_dot_spelling() {
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b".500"),
        OwnedValue::NumberLiteral(NumberRepr::Float(0.5), ".500".into())
    );
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"-.500"),
        OwnedValue::NumberLiteral(NumberRepr::Float(-0.5), "-.500".into())
    );
    // A bare `.` (no digit at all) still degrades to Null:
    // `has_leading_dot` returns `false` for it -- prefixing a `0`
    // doesn't make it strictly valid either, since there's still no
    // digit anywhere in the token.
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"."),
        OwnedValue::Null
    );
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"-."),
        OwnedValue::Null
    );
}

/// #2220: a trailing-dot mantissa immediately before an exponent marker
/// must preserve its own source spelling as a `NumberLiteral` too, the
/// same way the leading-dot case above does -- direct unit coverage of
/// `from_number_bytes`'s third escape, complementing the CLI-level
/// regression tests. `1.e999`'s magnitude overflows `f64`, so the
/// stored `NumberRepr` is `Float(INFINITY)` -- the literal text is what
/// makes the eventual jq-compat display (`1E+999`, not the `f64::MAX`
/// stand-in) correct, not this stored numeric value.
///
/// Code review: `OwnedValue`'s `PartialEq` for `NumberLiteral` compares
/// only the parsed `NumberRepr`, not the stored `Box<str>` text (two
/// literals that both overflow to the same infinity compare equal
/// regardless of spelling) -- `assert_eq!` against a full
/// `NumberLiteral(...)` value would silently pass even if this escape
/// stored a mangled or wrong literal, defeating the point of this
/// test. Match and assert on the literal text explicitly instead.
#[test]
fn test_from_number_bytes_preserves_trailing_dot_before_exponent_spelling() {
    for (bytes, expected_repr, expected_literal) in [
        (&b"1.e5"[..], NumberRepr::Float(100000.0), "1.e5"),
        (&b"-1.e5"[..], NumberRepr::Float(-100000.0), "-1.e5"),
        (&b"1.e999"[..], NumberRepr::Float(f64::INFINITY), "1.e999"),
        (
            &b"-1.e999"[..],
            NumberRepr::Float(f64::NEG_INFINITY),
            "-1.e999",
        ),
        // Composes with the leading-zero escape above: a token can
        // have both a redundant leading zero *and* a trailing dot
        // before its exponent at once (`007.e999`) -- neither escape
        // alone fixes it, since each only resolves its own half.
        (
            &b"007.e999"[..],
            NumberRepr::Float(f64::INFINITY),
            "007.e999",
        ),
        (
            &b"-007.e999"[..],
            NumberRepr::Float(f64::NEG_INFINITY),
            "-007.e999",
        ),
    ] {
        match OwnedValue::from_number_bytes::<JqSemantics>(bytes) {
            OwnedValue::NumberLiteral(repr, literal) => {
                assert_eq!(repr, expected_repr, "input {bytes:?}");
                assert_eq!(&*literal, expected_literal, "input {bytes:?}");
            }
            other => panic!("input {bytes:?}: expected NumberLiteral, got {other:?}"),
        }
    }
    // A trailing dot with *no* exponent (`1.`) is untouched by this
    // escape -- real jq doesn't preserve that spelling either (`[1.]`
    // -> `[1]`), so it still degrades to a plain `Float` via the
    // pre-existing fallback below, not a `NumberLiteral`.
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"1."),
        OwnedValue::Float(1.0)
    );
    // Genuinely malformed shapes (two dots) stay untouched by this
    // escape too: the inserted `0` can't make `1.5.3` valid either way.
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"1.5.3"),
        OwnedValue::Null
    );
}

#[test]
fn test_constructors() {
    assert_eq!(OwnedValue::null(), OwnedValue::Null);
    assert_eq!(OwnedValue::bool(true), OwnedValue::Bool(true));
    assert_eq!(OwnedValue::int(42), OwnedValue::Int(42));
    assert_eq!(OwnedValue::float(2.5), OwnedValue::Float(2.5));
    assert_eq!(
        OwnedValue::string("hello"),
        OwnedValue::String("hello".into())
    );
}

#[test]
fn test_truthy() {
    assert!(!OwnedValue::Null.is_truthy());
    assert!(!OwnedValue::Bool(false).is_truthy());
    assert!(OwnedValue::Bool(true).is_truthy());
    assert!(OwnedValue::Int(0).is_truthy()); // 0 is truthy in jq!
    assert!(OwnedValue::String(String::new().into()).is_truthy()); // "" is truthy in jq!
    assert!(OwnedValue::array().is_truthy()); // [] is truthy in jq!
}

#[test]
fn test_type_name() {
    assert_eq!(OwnedValue::Null.type_name(), "null");
    assert_eq!(OwnedValue::Bool(true).type_name(), "boolean");
    assert_eq!(OwnedValue::Int(42).type_name(), "number");
    assert_eq!(OwnedValue::Float(2.5).type_name(), "number");
    assert_eq!(
        OwnedValue::String(String::new().into()).type_name(),
        "string"
    );
    assert_eq!(OwnedValue::array().type_name(), "array");
    assert_eq!(
        OwnedValue::Object(IndexMap::new().into()).type_name(),
        "object"
    );
}

#[test]
fn test_length() {
    assert_eq!(OwnedValue::Null.length(), Some(0));
    assert_eq!(OwnedValue::String("hello".into()).length(), Some(5));
    assert_eq!(OwnedValue::String("héllo".into()).length(), Some(5)); // Unicode
    assert_eq!(
        OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]).length(),
        Some(2)
    );
    assert_eq!(OwnedValue::Bool(true).length(), None);
    assert_eq!(OwnedValue::Int(42).length(), None);
}

#[test]
fn test_to_json() {
    assert_eq!(OwnedValue::Null.to_json(), "null");
    assert_eq!(OwnedValue::Bool(true).to_json(), "true");
    assert_eq!(OwnedValue::Bool(false).to_json(), "false");
    assert_eq!(OwnedValue::Int(42).to_json(), "42");
    assert_eq!(OwnedValue::Float(2.5).to_json(), "2.5");
    assert_eq!(OwnedValue::String("hello".into()).to_json(), "\"hello\"");
    assert_eq!(
        OwnedValue::String("hello\nworld".into()).to_json(),
        "\"hello\\nworld\""
    );
    assert_eq!(
        OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]).to_json(),
        "[1,2]"
    );
}

/// `to_json` is what `tojson`, `@json`, `tostring` and string interpolation
/// all render through, so its escaping has to be jq's. Pinned against
/// jq-1.7.1 (#385):
///
/// ```console
/// $ printf '"a\\u0001b\\u007fc\\u0085d\\u0008e\\u000cf"' | jq -r tojson | od -An -c
///     "   a   \   u   0   0   0   1   b   \   u   0   0   7   f   c
///   302 205   d   \   b   e   \   f   f   "  \n
/// ```
#[test]
fn test_to_json_string_escaping_matches_jq() {
    let json = |s: &str| OwnedValue::String(s.into()).to_json();

    // Backspace and form feed take jq's short forms, not the long
    // \u0008/\u000c that yq uses.
    assert_eq!(json("\u{8}\u{c}"), "\"\\b\\f\"");
    // Other C0 controls, and DEL, take the long form.
    assert_eq!(json("\u{1}\u{1f}"), "\"\\u0001\\u001f\"");
    assert_eq!(json("\u{7f}"), "\"\\u007f\"");
    // C1 controls are emitted raw: `char::is_control()` covers them but
    // JSON does not require escaping them and jq does not escape them.
    assert_eq!(json("a\u{85}b"), "\"a\u{85}b\"");
    assert_eq!(json("\u{80}\u{9f}"), "\"\u{80}\u{9f}\"");
    // Non-ASCII is untouched, above and below the BMP.
    assert_eq!(json("café 😀"), "\"café 😀\"");
    // Object keys take the same treatment as values.
    let mut obj = IndexMap::new();
    obj.insert("k\u{85}\u{8}".to_string(), OwnedValue::Int(1));
    assert_eq!(
        OwnedValue::Object(obj.into()).to_json(),
        "{\"k\u{85}\\b\":1}"
    );
}

/// Whatever `to_json` emits has to parse back to the value it came from —
/// the escaping change must not make a control character round-trip badly.
#[test]
fn test_to_json_round_trips_through_a_parser() {
    for cp in (0u32..=0xFF).chain([0x2028, 0x1F600]) {
        let c = char::from_u32(cp).unwrap();
        let value = OwnedValue::String(SharableString::from(c));
        let json = value.to_json();
        let parsed: serde_json::Value =
            serde_json::from_str(&json).unwrap_or_else(|e| panic!("U+{cp:04X}: {json:?}: {e}"));
        assert_eq!(
            parsed.as_str(),
            Some(String::from(c).as_str()),
            "U+{cp:04X}"
        );
    }
}

#[test]
fn test_from_literal() {
    assert_eq!(OwnedValue::from(Literal::Null), OwnedValue::Null);
    assert_eq!(
        OwnedValue::from(Literal::Bool(true)),
        OwnedValue::Bool(true)
    );
    assert_eq!(OwnedValue::from(Literal::Int(42)), OwnedValue::Int(42));
    assert_eq!(
        OwnedValue::from(Literal::Float(2.5)),
        OwnedValue::Float(2.5)
    );
    assert_eq!(
        OwnedValue::from(Literal::String("hello".into())),
        OwnedValue::String("hello".into())
    );
    // #1035: a filter-literal number keeps its own source spelling
    // through this conversion too, same as `literal_to_owned`'s
    // sibling in eval.rs.
    match OwnedValue::from(Literal::number_literal("1.500".to_string())) {
        OwnedValue::NumberLiteral(NumberRepr::Float(f), text) => {
            assert_eq!(f, 1.5);
            assert_eq!(text.as_ref(), "1.500");
        }
        other => panic!("expected NumberLiteral, got {other:?}"),
    }
    // Borrowed `From<&Literal>` agrees with owned `From<Literal>` across every variant.
    for lit in [
        Literal::Null,
        Literal::Bool(false),
        Literal::Int(-7),
        Literal::Float(3.5),
        Literal::String("borrowed".into()),
        Literal::number_literal("42".to_string()),
        Literal::number_literal("12345678901234567890".to_string()),
    ] {
        assert_eq!(OwnedValue::from(&lit), OwnedValue::from(lit));
    }
}

#[test]
fn test_collection_constructors() {
    assert_eq!(OwnedValue::array(), OwnedValue::array());
    assert_eq!(
        OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)]),
        OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
    );
    assert_eq!(
        OwnedValue::object(),
        OwnedValue::Object(IndexMap::new().into())
    );
    let obj = OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]);
    assert_eq!(obj.as_object().unwrap().get("a"), Some(&OwnedValue::Int(1)));
}

#[test]
fn test_is_null() {
    assert!(OwnedValue::Null.is_null());
    assert!(!OwnedValue::Bool(false).is_null());
    assert!(!OwnedValue::Int(0).is_null());
}

#[test]
fn test_is_number() {
    assert!(OwnedValue::Int(1).is_number());
    assert!(OwnedValue::Float(1.5).is_number());
    assert!(OwnedValue::NumberLiteral(NumberRepr::Int(1), "1".into()).is_number());
    assert!(!OwnedValue::String("1".into()).is_number());
    assert!(!OwnedValue::Bool(true).is_number());
    assert!(!OwnedValue::Null.is_number());
    assert!(!OwnedValue::array().is_number());
}

#[test]
fn test_as_bool() {
    assert_eq!(OwnedValue::Bool(true).as_bool(), Some(true));
    assert_eq!(OwnedValue::Bool(false).as_bool(), Some(false));
    assert_eq!(OwnedValue::Int(1).as_bool(), None);
    assert_eq!(OwnedValue::Null.as_bool(), None);
}

#[test]
fn test_as_i64() {
    assert_eq!(OwnedValue::Int(42).as_i64(), Some(42));
    // A float with an integral value converts to i64...
    assert_eq!(OwnedValue::Float(3.0).as_i64(), Some(3));
    // ...but a fractional float does not.
    assert_eq!(OwnedValue::Float(3.5).as_i64(), None);
    assert_eq!(OwnedValue::String("3".into()).as_i64(), None);
}

#[test]
fn test_as_f64() {
    assert_eq!(OwnedValue::Int(42).as_f64(), Some(42.0));
    assert_eq!(OwnedValue::Float(2.5).as_f64(), Some(2.5));
    assert_eq!(OwnedValue::Bool(true).as_f64(), None);
}

#[test]
fn test_as_str() {
    assert_eq!(OwnedValue::String("hi".into()).as_str(), Some("hi"));
    assert_eq!(OwnedValue::Int(1).as_str(), None);
}

#[test]
fn test_as_array_and_mut() {
    let mut v = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
    assert_eq!(v.as_array(), Some(&[OwnedValue::Int(1)][..]));
    v.as_array_mut().unwrap().push(OwnedValue::Int(2));
    assert_eq!(
        v,
        OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Int(2)])
    );
    assert_eq!(OwnedValue::Null.as_array(), None);
    assert!(OwnedValue::Null.as_array_mut().is_none());
}

#[test]
fn test_as_object_and_mut() {
    let mut map = IndexMap::new();
    map.insert("a".to_string(), OwnedValue::Int(1));
    let mut v = OwnedValue::Object(map.into());
    assert_eq!(v.as_object().unwrap().len(), 1);
    v.as_object_mut()
        .unwrap()
        .insert("b".to_string(), OwnedValue::Int(2));
    assert_eq!(v.as_object().unwrap().len(), 2);
    assert_eq!(OwnedValue::Int(1).as_object(), None);
    assert_eq!(OwnedValue::Int(1).as_object_mut(), None);
}

#[test]
fn test_from_primitives() {
    assert_eq!(OwnedValue::from(true), OwnedValue::Bool(true));
    assert_eq!(OwnedValue::from(7i64), OwnedValue::Int(7));
    assert_eq!(OwnedValue::from(1.5f64), OwnedValue::Float(1.5));
    assert_eq!(
        OwnedValue::from(String::from("s")),
        OwnedValue::String("s".into())
    );
    assert_eq!(OwnedValue::from("s"), OwnedValue::String("s".into()));
}

#[test]
fn test_eq_is_numeric_across_int_and_float() {
    // The whole point of the hand-written `PartialEq`: `1 == 1.0` (#156).
    assert_eq!(OwnedValue::Int(1), OwnedValue::Float(1.0));
    assert_eq!(OwnedValue::Float(1.0), OwnedValue::Int(1));
    assert_eq!(OwnedValue::Int(-7), OwnedValue::Float(-7.0));
    assert_ne!(OwnedValue::Int(1), OwnedValue::Float(1.5));
    assert_ne!(OwnedValue::Float(1.5), OwnedValue::Int(1));
    // Same-representation comparisons are unchanged.
    assert_eq!(OwnedValue::Int(2), OwnedValue::Int(2));
    assert_ne!(OwnedValue::Int(2), OwnedValue::Int(3));
    assert_eq!(OwnedValue::Float(2.5), OwnedValue::Float(2.5));
}

#[test]
fn test_eq_int_int_keeps_i64_precision() {
    // Widening both sides to f64 would collapse these two; jq 1.7 keeps
    // integer literal precision here and so do we.
    assert_ne!(
        OwnedValue::Int(9_007_199_254_740_993),
        OwnedValue::Int(9_007_199_254_740_992)
    );
}

#[test]
fn test_eq_nan_is_never_equal() {
    // Matches jq: `nan == nan` is false. This is why equality cannot be
    // expressed as `compare_values(..) == Equal` -- `compare_values` orders
    // NaN as strictly `Less` than every number, including another NaN
    // (#421), not `Equal`.
    let nan = OwnedValue::Float(f64::NAN);
    assert_ne!(nan, nan.clone());
    assert_ne!(nan, OwnedValue::Int(0));
    // Infinities, by contrast, do compare equal to themselves.
    assert_eq!(
        OwnedValue::Float(f64::INFINITY),
        OwnedValue::Float(f64::INFINITY)
    );
    assert_ne!(
        OwnedValue::Float(f64::INFINITY),
        OwnedValue::Float(f64::NEG_INFINITY)
    );
}

#[test]
fn test_eq_signed_zero() {
    // jq: `-0.0 == 0` and `-0.0 == 0.0` are both true.
    assert_eq!(OwnedValue::Float(-0.0), OwnedValue::Int(0));
    assert_eq!(OwnedValue::Float(-0.0), OwnedValue::Float(0.0));
}

#[test]
fn test_eq_recurses_through_containers() {
    // `Vec`/`IndexMap` inherit element equality, so containers are numeric-aware too.
    assert_eq!(
        OwnedValue::array_from(vec![OwnedValue::Int(1)]),
        OwnedValue::array_from(vec![OwnedValue::Float(1.0)])
    );
    assert_ne!(
        OwnedValue::array_from(vec![OwnedValue::Int(1)]),
        OwnedValue::array_from(vec![OwnedValue::Float(1.0), OwnedValue::Int(2)])
    );
    assert_eq!(
        OwnedValue::object_from([("a".to_string(), OwnedValue::Int(1))]),
        OwnedValue::object_from([("a".to_string(), OwnedValue::Float(1.0))])
    );
    // Objects compare order-insensitively, as in jq.
    assert_eq!(
        OwnedValue::object_from([
            ("a".to_string(), OwnedValue::Int(1)),
            ("b".to_string(), OwnedValue::Int(2)),
        ]),
        OwnedValue::object_from([
            ("b".to_string(), OwnedValue::Float(2.0)),
            ("a".to_string(), OwnedValue::Int(1)),
        ])
    );
}

#[test]
fn test_eq_across_types_is_false() {
    // Numbers are only conflated with each other -- never with other types.
    assert_ne!(OwnedValue::Int(1), OwnedValue::String("1".into()));
    assert_ne!(OwnedValue::Int(1), OwnedValue::Bool(true));
    assert_ne!(OwnedValue::Int(0), OwnedValue::Bool(false));
    assert_ne!(OwnedValue::Int(0), OwnedValue::Null);
    assert_ne!(OwnedValue::Float(0.0), OwnedValue::Null);
    assert_ne!(
        OwnedValue::array(),
        OwnedValue::Object(IndexMap::new().into())
    );
}

#[test]
fn test_from_vec() {
    let v: OwnedValue = vec![1i64, 2, 3].into();
    assert_eq!(
        v,
        OwnedValue::Array(vec![OwnedValue::Int(1), OwnedValue::Int(2), OwnedValue::Int(3)].into())
    );
}

// =========================================================================
// NumberLiteral (#387: tostring/tojson lose a number's source literal)
// =========================================================================

#[test]
fn test_from_number_literal_picks_int_or_float() {
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("42"),
        OwnedValue::NumberLiteral(NumberRepr::Int(42), "42".into())
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1.0"),
        OwnedValue::NumberLiteral(NumberRepr::Float(1.0), "1.0".into())
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1e100"),
        OwnedValue::NumberLiteral(NumberRepr::Float(1e100), "1e100".into())
    );
}

#[test]
fn test_number_literal_eq_matches_plain_int_and_float() {
    // A NumberLiteral is numerically equal to the plain variant it parses
    // to, and to the other representation of the same number -- equality
    // never looks at the source text (#387).
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("42"),
        OwnedValue::Int(42)
    );
    assert_eq!(
        OwnedValue::Int(42),
        OwnedValue::from_number_literal::<JqSemantics>("42")
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1.0"),
        OwnedValue::Float(1.0)
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1.0"),
        OwnedValue::Int(1)
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1e0"),
        OwnedValue::from_number_literal::<JqSemantics>("1")
    );
    assert_ne!(
        OwnedValue::from_number_literal::<JqSemantics>("1.5"),
        OwnedValue::Int(1)
    );
}

#[test]
fn test_number_repr_agrees_with_partial_eq_across_variants() {
    // `number_repr` must return the same `NumberRepr` regardless of which
    // of the three numeric variants a value happens to be in, and
    // `numeric_repr_cmp` must call two values `Equal` exactly when
    // `numeric_repr_eq` calls them equal -- otherwise ordering-based
    // consumers (`sort`, `group_by`, `unique`) can disagree with `==`
    // about the very same pair (#387: this actually happened for a
    // `NumberLiteral` operand above 2^53, before `compare_values` was
    // rewritten to share this exact dispatch with equality).
    let pairs = [
        (
            OwnedValue::Int(42),
            OwnedValue::from_number_literal::<JqSemantics>("42"),
        ),
        (
            OwnedValue::Float(1.5),
            OwnedValue::from_number_literal::<JqSemantics>("1.5"),
        ),
        (
            OwnedValue::from_number_literal::<JqSemantics>("1.0"),
            OwnedValue::from_number_literal::<JqSemantics>("1e0"),
        ),
        // The precision-boundary case #387 regressed: a `NumberLiteral`
        // `Int` above 2^53 against a `Float` that collapses to the same
        // `f64` value on widening.
        (
            OwnedValue::from_number_literal::<JqSemantics>("9007199254740993"),
            OwnedValue::Float(9007199254740992.0),
        ),
        // An 18-digit `Int` literal against the double jq's own literal
        // rounding produces for it: *unequal* under the mode-blind plain
        // widening (`PartialEq`, `numeric_repr_cmp`), which is the pair
        // both must agree on; jq-mode `==` answers separately through
        // `jq_numeric_cmp` (#2906, tested below).
        (
            OwnedValue::from_number_literal::<JqSemantics>("869389897822472004"),
            OwnedValue::Float(869389897822471936.0),
        ),
    ];
    for (a, b) in pairs {
        let are_eq = a == b;
        let ra = a.number_repr().expect("numeric operand");
        let rb = b.number_repr().expect("numeric operand");
        assert_eq!(
            numeric_repr_eq(ra, rb),
            are_eq,
            "numeric_repr_eq disagrees with OwnedValue::eq for {a:?} vs {b:?}"
        );
        assert_eq!(
            numeric_repr_cmp(ra, rb) == core::cmp::Ordering::Equal,
            are_eq,
            "numeric_repr_cmp disagrees with OwnedValue::eq for {a:?} vs {b:?}"
        );
    }
}

/// #2906: `cmp_decimal_literals` is jq's `decNumberCompare` on two
/// literal spellings -- exact, so doubles never enter into it.
#[test]
fn test_cmp_decimal_literals_is_exact_2906() {
    use core::cmp::Ordering::{Equal, Greater, Less};
    for (a, b, want) in [
        ("869389897822472004", "869389897822472004.0", Equal),
        ("869389897822472004", "869389897822471936.5", Greater),
        ("869389897822472004", "869389897822472000.5", Greater),
        ("869389897822472004", "869389897822472004.5", Less),
        ("9007199254740993", "9007199254740992.0", Greater),
        ("1.00000000000000001", "1.0", Greater),
        ("1.0", "1", Equal),
        ("1.50", "1.5", Equal),
        ("1e2", "100", Equal),
        ("1E+2", "99.999999999999999999", Greater),
        ("0.1", "1e-1", Equal),
        (".5", "0.5", Equal),
        ("-.5", "-0.5", Equal),
        ("-0", "0", Equal),
        ("0.0", "-0.0e5", Equal),
        ("-1", "1", Less),
        ("-2", "-10", Greater),
        ("-2.5", "-2.25", Less),
        ("12", "123", Less),
        ("123", "12", Greater),
        ("1e999", "1e1000", Less),
        ("1e-400", "0", Greater),
        ("-1e-400", "0", Less),
        // #7924: past `Emax` both are decNumber's infinity, so equal (jq 1.7.1 and 1.8.2).
        ("1e999999999999999999999", "2e999999999999999999999", Equal),
        // Exponents too long for `i128` saturate; the fraction and
        // digit-count adjustments must not overflow around them.
        (
            "1.5e999999999999999999999999999999999999999999999",
            "2e999999999999999999999999999999999999999999999",
            Equal,
        ),
        // #7924: past `Etiny` both round to zero.
        (
            "1.5e-999999999999999999999999999999999999999999999",
            "0",
            Equal,
        ),
        (
            "-0.25e-999999999999999999999999999999999999999999999",
            "0",
            Equal,
        ),
    ] {
        assert_eq!(cmp_decimal_literals(a, b), want, "{a} vs {b}");
        assert_eq!(cmp_decimal_literals(b, a), want.reverse(), "{b} vs {a}");
    }
}

/// #7924: `cmp_decimal_literals` compares each literal as jq's decNumber holds it once parsed:
/// rounded half-up to `Etiny` (-1147483646) below, an infinity past `Emax` (999999999) above.
/// Every pair was captured from jq 1.7.1 (`/usr/bin/jq -nc '[A == B, A < B]'`), and jq 1.8.2
/// agrees.
#[test]
fn test_cmp_decimal_literals_rounds_as_decnumber_parses_7924() {
    use core::cmp::Ordering::{Equal, Greater, Less};
    for (a, b, want) in [
        ("1e-1999999999", "0", Equal),
        ("-1e-1999999999", "0", Equal),
        ("1e-1147483647", "0", Equal),
        ("4.99e-1147483647", "0", Equal),
        ("1e-1147483646", "0", Greater),
        ("12e-1147483647", "1e-1147483646", Equal),
        ("15e-1147483647", "2e-1147483646", Equal),
        ("25e-1147483647", "3e-1147483646", Equal),
        ("5e-1147483647", "1e-1147483646", Equal),
        ("-5e-1147483647", "-1e-1147483646", Equal),
        ("99.5e-1147483647", "1e-1147483645", Equal),
        ("9.95e-1147483646", "1e-1147483645", Equal),
        ("1.5e-1147483646", "2e-1147483646", Equal),
        ("123456789e-1147483650", "12346e-1147483646", Equal),
        ("1234567895e-1147483655", "12346e-1147483650", Equal),
        // Rounded down to `100E-1147483646`, whose trailing zeros fold into the exponent.
        ("1001e-1147483647", "1e-1147483644", Equal),
        ("1001e-1147483647", "1.01e-1147483644", Less),
        ("1e-400", "1e-1999999999", Greater),
        ("1e999999999", "1e1000000000", Less),
        ("9.99e999999999", "1e1000000000", Less),
        ("10e999999999", "1e1000000000", Equal),
        ("1e1000000000", "2e1000000000", Equal),
        ("1e1999999999", "1e1000000000", Equal),
        ("-1e1000000000", "-2e1000000000", Equal),
        ("-1e1000000000", "1e1000000000", Less),
        ("0.1e1000000000", "1e999999999", Equal),
    ] {
        assert_eq!(cmp_decimal_literals(a, b), want, "{a} vs {b}");
        assert_eq!(cmp_decimal_literals(b, a), want.reverse(), "{b} vs {a}");
    }
    // A document's spelled infinity (#7469) is the infinity a literal past `Emax` becomes.
    for (a, b, want) in [
        ("Infinity", "1e1000000000", Equal),
        ("-Infinity", "-2e1000000000", Equal),
        ("Infinity", "1e999999999", Greater),
        ("-infinity", "-1e999999999", Less),
    ] {
        assert_eq!(cmp_literal_texts(a, b), want, "{a} vs {b}");
        assert_eq!(cmp_literal_texts(b, a), want.reverse(), "{b} vs {a}");
    }
    for zero in ["1e-1999999999", "4.99e-1147483647", "0e5", "0.0"] {
        assert!(literal_rounds_to_zero(zero), "{zero}");
    }
    for nonzero in [
        "5e-1147483647",
        "1e-1147483646",
        "1e-400",
        "1e1000000000",
        "Infinity",
        "infinity",
    ] {
        assert!(!literal_rounds_to_zero(nonzero), "{nonzero}");
    }
}

/// #2906: jq-mode number comparison -- two literals exactly, a literal
/// against a computed double through the 17-digit rounding. Every
/// expectation was captured live against `/usr/bin/jq` 1.7.1.
#[test]
fn test_jq_numeric_cmp_literal_pairs_exact_and_computed_pairs_rounded_2906() {
    use core::cmp::Ordering::{Equal, Greater, Less};
    let lit = OwnedValue::from_number_literal::<JqSemantics>;
    let computed = |f: f64| OwnedValue::Float(f);
    // `869389897822472004 + 0` in jq: the literal rounds to ...000, whose
    // nearest double is ...1936.
    let sum = computed(869389897822471936.0);
    for (a, b, want) in [
        // literal vs computed: widen through the literal rounding
        (lit("869389897822472004"), sum.clone(), Equal),
        (OwnedValue::Int(869389897822472004), sum.clone(), Equal),
        (OwnedValue::Int(3), sum.clone(), Less),
        (lit("869389897822472000"), sum.clone(), Equal),
        (lit("869389897822472100"), sum.clone(), Greater),
        (lit("869389897822471936.0"), sum.clone(), Equal),
        // literal vs literal: exact decimals, no rounding on either side
        (
            lit("869389897822472004"),
            lit("869389897822471936.0"),
            Greater,
        ),
        (
            lit("869389897822472004"),
            lit("869389897822472004.0"),
            Equal,
        ),
        (
            lit("869389897822472004"),
            lit("869389897822471936.5"),
            Greater,
        ),
        (
            lit("869389897822472004"),
            lit("869389897822472000.5"),
            Greater,
        ),
        (lit("869389897822472004"), lit("869389897822472064.0"), Less),
        // A bare `Int` is computed (#6275): a double against the
        // literal's digits-rounded double, never the exact digits.
        (OwnedValue::Int(2), lit("2.00000000000000000001"), Equal),
        (OwnedValue::Int(2), lit("2.0000000000000004"), Less),
        (lit("2.00000000000000000001"), OwnedValue::Int(2), Equal),
        (OwnedValue::Int(0), lit("1e-400"), Equal),
        (OwnedValue::Int(3), OwnedValue::Float(3.0), Equal),
        (
            OwnedValue::Int(9007199254740992),
            lit("9007199254740993"),
            Equal,
        ),
        (
            OwnedValue::Int(9007199254740992),
            lit("9007199254740994"),
            Less,
        ),
        (
            lit("9007199254740993"),
            OwnedValue::Int(9007199254740992),
            Equal,
        ),
        (
            OwnedValue::Int(-9007199254740992),
            lit("-9007199254740993"),
            Equal,
        ),
        // Two bare `Int`s past 2^53 stay exact (the `range` walk's values,
        // ordered by `compare_values` as `i64` too), and so does a
        // literal pair.
        (
            OwnedValue::Int(9007199254740992),
            OwnedValue::Int(9007199254740993),
            Less,
        ),
        (
            OwnedValue::Int(9007199254740992),
            OwnedValue::Int(9007199254740994),
            Less,
        ),
        (lit("9007199254740993"), lit("9007199254740992"), Greater),
        (
            lit("9007199254740993"),
            OwnedValue::Int(9007199254740994),
            Less,
        ),
        (lit("9007199254740993"), lit("9007199254740992.0"), Greater),
        (lit("1.00000000000000001"), lit("1.0"), Greater),
        (lit("1.50"), lit("1.5"), Equal),
        (lit("1e999"), lit("1e1000"), Less),
        (OwnedValue::Int(3), lit("3.0"), Equal),
        (OwnedValue::Int(3), OwnedValue::Int(4), Less),
        // computed vs computed, and the NaN rule
        (computed(1.5), computed(1.5), Equal),
        (computed(f64::NAN), computed(f64::NAN), Less),
        (lit("1"), computed(f64::NAN), Greater),
        (computed(-0.0), lit("0"), Equal),
    ] {
        assert_eq!(jq_numeric_cmp(&a, &b), Some(want), "{a:?} vs {b:?}");
        assert_eq!(
            owned_value_eq::<JqSemantics>(&a, &b),
            want == Equal,
            "jq-mode == disagrees with jq_numeric_cmp for {a:?} vs {b:?}"
        );
    }
    assert_eq!(jq_numeric_cmp(&OwnedValue::Null, &OwnedValue::Int(1)), None);
    assert_eq!(
        jq_numeric_cmp(&lit("1"), &OwnedValue::String("1".into())),
        None
    );
}

/// #2906: jq converts an integer literal to a double by first rounding
/// its decimal digits to 17 significant digits (half-even), then
/// rounding that to the nearest double. Every expectation here is the
/// double real jq 1.7.1 prints for `<literal> + 0`, compared bit-exact.
#[test]
fn test_jq_literal_int_to_f64_rounds_to_17_decimal_digits_2906() {
    let cases: [(i64, f64); 16] = [
        // Below 10^17 the 17-digit rounding is the identity.
        (0, 0.0),
        (9007199254740993, 9007199254740992.0),
        (10000000000000005, 10000000000000004.0),
        (99999999999999999, 100000000000000000.0),
        // 10^17 itself and a tie that rounds to the even kept digit.
        (100000000000000000, 100000000000000000.0),
        (100000000000000005, 100000000000000000.0),
        (100000000000000015, 100000000000000020.0),
        // The issue's own operand: 18 digits, rounds to ...000, whose
        // nearest double is ...1936 (tie to even), not the exact
        // integer's nearest double ...2064.
        (869389897822472004, 869389897822471936.0),
        // Ties on an odd/even kept digit.
        (123456789012345675, 123456789012345680.0),
        (123456789012345665, 123456789012345660.0),
        (123456789012345685, 123456789012345680.0),
        // Carry across every digit: 18 digits become 10^18.
        (999999999999999995, 1000000000000000000.0),
        // 19 digits round in units of 100.
        (1234567890123456750, 1234567890123456800.0),
        (1234567890123456650, 1234567890123456600.0),
        (i64::MAX, 9223372036854775808.0),
        (i64::MIN, -9223372036854775808.0),
    ];
    for (n, want) in cases {
        let got = jq_literal_int_to_f64(n);
        assert_eq!(
            got.to_bits(),
            want.to_bits(),
            "jq_literal_int_to_f64({n}) = {got}, want {want}"
        );
        // `0` negates to `-0.0` (a different bit pattern) and `i64::MIN`
        // has no negation, so those two only check the positive side.
        if let Some(negated) = n.checked_neg().filter(|_| n != 0) {
            assert_eq!(
                jq_literal_int_to_f64(negated).to_bits(),
                (-want).to_bits(),
                "jq_literal_int_to_f64 is not sign-symmetric at {n}"
            );
        }
    }
}

/// Round the decimal spelling of `n` to 17 significant digits and parse
/// the result -- an independent, string-based route to the same double
/// [`jq_literal_int_to_f64`] computes with integer arithmetic, mirroring
/// jq's own `decNumberToString` + `strtod` shape. `core`'s `{:.16e}`
/// formatter rounds an integer's coefficient half-even, exactly the
/// decNumber rule.
fn round_decimal_string_to_17_digits(n: i64) -> f64 {
    let sign = if n < 0 { "-" } else { "" };
    format!("{sign}{:.16e}", n.unsigned_abs())
        .parse::<f64>()
        .unwrap()
}

/// #2936: [`jq_literal_text_to_f64`] against `/usr/bin/jq` 1.7.1 on
/// 2,015 literals -- `tests/data/jq-literal-17-digit-oracle-2936.tsv`,
/// captured as `[.[] | . + 0 | tojson]` over the whole table in one call.
/// The rows are seeded random fractions of 18-30 digits, 19-digit
/// integers past `i64`, 20-30-digit integers, mantissa+exponent forms
/// over `e-320..e300`, a near-tie generator whose 18th-digit tails are
/// `5`, `50`, `500001`, `49999`, `5000000000000001`, `51`, `45`, `55`
/// (uniform digits almost never produce a tie, so the alphabet is part
/// of the claim), and the lenient spellings (`.27…`, `007.29…`, `-2.7…`,
/// `9.99999999999999999e5`'s carry, the subnormal tie, the overflow
/// boundary, `e400`/`e-390`). jq prints a double with 17 significant
/// digits, so parsing its text back gives the exact double it held
/// (an infinity is written `inf`/`-inf`, since jq prints one as the
/// `DBL_MAX` text).
///
/// The plain parse is the known-bad build: it must disagree with jq on
/// some rows (it does on 2-6% of random ones), or the table proves
/// nothing.
#[test]
fn test_jq_literal_text_to_f64_matches_jq_oracle_table_2936() {
    let table = include_str!("../../../tests/data/jq-literal-17-digit-oracle-2936.tsv");
    let mut rows = 0;
    let mut plain_disagrees = 0;
    for line in table.lines() {
        let Some((literal, jq_text)) = line.split_once('\t') else {
            panic!("malformed oracle row: {line:?}"); // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- the failure message for a malformed oracle table (#2936)"
        };
        rows += 1;
        // jq prints an infinite double as the `DBL_MAX` text, so the
        // capture asked `isinfinite` and wrote `inf`/`-inf` for those
        // rows rather than a text that would parse as finite.
        let expected: f64 = match jq_text {
            "inf" => f64::INFINITY,
            "-inf" => f64::NEG_INFINITY,
            _ => jq_text
                .parse()
                .unwrap_or_else(|_| panic!("jq's own output must parse: {jq_text:?}")),
        };
        let got = jq_literal_text_to_f64(literal)
            .unwrap_or_else(|| panic!("{literal:?} must be a number"));
        assert_eq!(
            got.to_bits(),
            expected.to_bits(),
            "{literal}: jq {jq_text}, got {got:e}"
        );
        let plain: f64 = literal.parse().unwrap();
        if plain.to_bits() != expected.to_bits() {
            plain_disagrees += 1;
        }
        // Sign symmetry: the negated text is the negated double.
        if !literal.starts_with('-') {
            let negated = format!("-{literal}");
            assert_eq!(
                jq_literal_text_to_f64(&negated).map(f64::to_bits),
                Some((-got).to_bits()),
                "{negated}"
            );
        }
        // The mode split: jq's parse is this helper, yq's is the plain
        // one. No row fits an `i64` (every integer row is past its
        // range), so the jq-mode repr is always the `Float` arm here.
        assert!(
            literal.parse::<i64>().is_err(),
            "table row fits i64: {literal}"
        );
        assert_eq!(
            parse_i64_or_f64_in::<JqSemantics>(literal),
            Some(NumberRepr::Float(got)),
            "{literal}"
        );
        assert_eq!(
            parse_i64_or_f64_in::<YqSemantics>(literal),
            parse_i64_or_f64(literal),
            "{literal}"
        );
    }
    assert!(rows > 2000, "oracle table too small: {rows}");
    assert!(
        plain_disagrees > 40,
        "the table must separate the plain parse from jq's ({plain_disagrees} rows do)"
    );
}

/// #2936: the hand-checked rows, each captured from jq 1.7.1, and the
/// fast path's identity on every literal of at most 17 significant
/// digits.
#[test]
fn test_jq_literal_text_to_f64_rows_2936() {
    for (literal, expected) in [
        ("2.7293109604053567083", 2.7293109604053565),
        ("869389897822472004.9", 869389897822471936.0),
        ("99999999999999999999", 1e20),
        ("9.99999999999999999e5", 1000000.0),
        ("9.999999999999999950e22", 1e23),
        ("2.4703282292062327209e-324", 0.0),
        ("1.797693134862315808e308", f64::MAX),
        ("1.00000000000000000001e400", f64::INFINITY),
        ("1.00000000000000000001e-390", 0.0),
        (
            "0.00000000000000000000000000001234567890123456789",
            1.2345678901234569e-29,
        ),
        (".27293109604053567083", 0.27293109604053567),
        ("007.29310960405356708", 7.2931096040535675),
        ("1.e5", 1e5),
        ("-.5", -0.5),
        ("0", 0.0),
        ("-0", -0.0),
        ("0.000", 0.0),
        ("1e400", f64::INFINITY),
    ] {
        let got = jq_literal_text_to_f64(literal).unwrap();
        assert_eq!(got.to_bits(), expected.to_bits(), "{literal}: got {got:e}");
    }
    for short in [
        "0",
        "1",
        "-1",
        "1.5",
        "1.500",
        "12345678901234567",
        "1.2345678901234567",
        "0.1",
        "1e10",
        "1E+10",
        "-1.5e-3",
        "9007199254740993",
        "123456789012345678",
        "999999999999999999",
        "0.5000000000000000",
        "3.141592653589793",
    ] {
        assert_eq!(
            jq_literal_text_to_f64(short).map(f64::to_bits),
            Some(short.parse::<f64>().unwrap().to_bits()),
            "{short} has at most 17 significant digits and must take the plain parse"
        );
    }
    // A `+`-signed literal reaches this helper only through
    // `parse_i64_or_f64_in` on text a caller has not peeled; the sign
    // is read the same way `-` is.
    assert_eq!(
        jq_literal_text_to_f64("+2.7293109604053567083").map(f64::to_bits),
        Some(2.7293109604053565f64.to_bits())
    );
    assert_eq!(
        parse_i64_or_f64_in::<JqSemantics>("+123456789012345678901"),
        Some(NumberRepr::Float(1.2345678901234568e20))
    );
    assert_eq!(
        parse_i64_or_f64_in::<JqSemantics>("123"),
        Some(NumberRepr::Int(123))
    );
    assert_eq!(significant_digit_count("007.500"), 4);
    assert_eq!(significant_digit_count("1e400"), 1);
    assert_eq!(significant_digit_count("0.000"), 0);
    assert_eq!(significant_digit_count("-.5"), 1);
    assert_eq!(significant_digit_count("123456789012345678"), 18);
    assert_eq!(jq_literal_text_to_f64("abc"), None);
    assert_eq!(jq_literal_text_to_f64(""), None);
    // A malformed span past 17 digits is not a number either (code
    // review of #2936: an earlier revision read a valid prefix out of
    // these and fabricated a value where the funnels answer #966's
    // `null`); the short spellings never reached the slow path.
    for malformed in [
        "123456789012345678901e",
        "123456789012345678901e+",
        "123456789012345678901.2.3",
        "1.23456789012345678901e5e5",
        "123456789012345678901-2",
        "123456789012345678901e5x",
    ] {
        assert_eq!(jq_literal_text_to_f64(malformed), None, "{malformed}");
        assert_eq!(
            parse_i64_or_f64_in::<JqSemantics>(malformed),
            parse_i64_or_f64(malformed),
            "{malformed}: both modes must refuse it"
        );
    }
}

/// #2906: property check of [`jq_literal_int_to_f64`] over seeded
/// pseudo-random `i64`s spanning every magnitude -- against the
/// independent string-based rounding above, sign symmetry, the
/// "already a double, so a no-op" lemma the helper's soundness rests
/// on, monotonicity, and yq mode's untouched plain cast.
#[test]
fn test_jq_literal_int_to_f64_properties_2906() {
    use rand::{Rng, SeedableRng};
    use rand_chacha::ChaCha8Rng;
    let mut rng = ChaCha8Rng::seed_from_u64(0x2906_2906_2906_2906);
    let mut previous: Option<(i64, f64)> = None;
    for i in 0..20_000 {
        // Spread the samples across the 18/19-digit band and below it,
        // rather than letting a uniform u64 land past 10^18 nearly every
        // time.
        let raw = rng.next_u64();
        let n = match i % 4 {
            0 => (raw % 1_000_000_000_000_000_000) as i64,
            1 => (raw % 100_000_000_000_000_000) as i64 + 100_000_000_000_000_000,
            2 => raw as i64,
            _ => (raw % 1_000_000_000_000_000_000) as i64 + 1_000_000_000_000_000_000,
        };
        let got = jq_literal_int_to_f64(n);
        assert_eq!(
            got.to_bits(),
            round_decimal_string_to_17_digits(n).to_bits(),
            "integer and string roundings disagree at {n}"
        );
        if let Some(negated) = n.checked_neg().filter(|_| n != 0) {
            assert_eq!(
                jq_literal_int_to_f64(negated).to_bits(),
                (-got).to_bits(),
                "not sign-symmetric at {n}"
            );
        }
        let as_double = n as f64;
        if as_double as i64 == n {
            assert_eq!(
                got.to_bits(),
                as_double.to_bits(),
                "an exactly representable {n} must round to itself"
            );
        }
        assert_eq!(
            int_to_f64::<YqSemantics>(n).to_bits(),
            as_double.to_bits(),
            "yq mode must stay a plain cast at {n}"
        );
        assert_eq!(int_to_f64::<JqSemantics>(n).to_bits(), got.to_bits());
        if let Some((prev_n, prev_got)) = previous {
            if prev_n <= n {
                assert!(prev_got <= got, "not monotone: {prev_n} -> {n}");
            } else {
                assert!(prev_got >= got, "not monotone: {prev_n} -> {n}");
            }
        }
        previous = Some((n, got));
    }
}

#[test]
fn test_number_repr_is_none_for_non_numeric_variants() {
    assert_eq!(OwnedValue::Null.number_repr(), None);
    assert_eq!(OwnedValue::Bool(true).number_repr(), None);
    assert_eq!(OwnedValue::String("x".into()).number_repr(), None);
    assert_eq!(OwnedValue::array().number_repr(), None);
    assert_eq!(OwnedValue::object().number_repr(), None);
}

#[test]
fn test_number_literal_type_name_and_conversions() {
    let lit = OwnedValue::from_number_literal::<JqSemantics>("1e100");
    assert_eq!(lit.type_name(), "number");
    assert_eq!(lit.as_f64(), Some(1e100));
    assert_eq!(lit.as_i64(), None); // not integral

    let int_lit = OwnedValue::from_number_literal::<JqSemantics>("42");
    assert_eq!(int_lit.as_i64(), Some(42));
    assert_eq!(int_lit.as_f64(), Some(42.0));

    // A NumberLiteral backed by an integral Float representation also
    // converts to i64, just like plain OwnedValue::Float does.
    let float_int_lit = OwnedValue::from_number_literal::<JqSemantics>("2.0");
    assert_eq!(float_int_lit.as_i64(), Some(2));
}

#[test]
fn test_number_literal_to_json_preserves_source_spelling() {
    // Preserved verbatim where jq's own canonical formatting agrees with
    // the source text...
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("42").to_json(),
        "42"
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1.0").to_json(),
        "1.0"
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("-0.0").to_json(),
        "-0.0"
    );
    // ...and reformatted into jq's canonical spelling where it doesn't --
    // this is the exact repro from #387, pinned against jq-1.7.1.
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1e100").to_json(),
        "1E+100"
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1e-7").to_json(),
        "1E-7"
    );
}

#[test]
fn test_number_literal_to_json_overflow_to_infinity_echoes_mantissa_1087() {
    // "1e400" overflows f64 to infinity during parsing even though the
    // source text is a normal-looking (if extreme) JSON number token.
    // Unlike a bare computed `Float` (which has no source text and
    // renders `DBL_MAX` text), a `NumberLiteral` still has one to fall
    // back to -- confirmed live against jq 1.7.1, `1e400 | .` (identity)
    // echoes `1E+400`, not `null` (#1087; this test's own name/premise
    // predates that finding).
    let lit = OwnedValue::from_number_literal::<JqSemantics>("1e400");
    assert!(matches!(
        lit,
        OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if f.is_infinite()
    ));
    assert_eq!(lit.to_json(), "1E+400");
}

#[test]
fn test_computed_float_to_json_infinity_is_dbl_max_text_1087() {
    // A genuinely *computed* Infinity (no source literal to echo, e.g.
    // the `infinite` builtin or an arithmetic overflow) renders jq's own
    // `DBL_MAX` text instead -- confirmed live against jq 1.7.1, `null |
    // infinite` is `1.7976931348623157e+308`.
    assert_eq!(
        OwnedValue::Float(f64::INFINITY).to_json(),
        "1.7976931348623157e+308"
    );
    assert_eq!(
        OwnedValue::Float(f64::NEG_INFINITY).to_json(),
        "-1.7976931348623157e+308"
    );
    // NaN still has no fallback text in either case and stays `null`.
    assert_eq!(OwnedValue::Float(f64::NAN).to_json(), "null");
}

#[test]
fn test_nan_sentinel_is_unparseable_as_a_real_number() {
    // Load-bearing for #472: `NAN_SENTINEL` is only safe to reserve as an
    // out-of-band NaN marker because it can never arise from a
    // legitimately formatted number -- both parses must fail today.
    assert!(NAN_SENTINEL.parse::<f64>().is_err());
    assert!(NAN_SENTINEL.parse::<i64>().is_err());
}

/// #2902: yq's JSON decoder types a whole-valued float as an int, with
/// Go's saturating `int64` round-trip deciding the boundary -- every
/// row captured from yq v4.53.3 with `-p json` (`.x | type` / `.x`).
#[test]
fn test_from_number_literal_plain_types_a_whole_json_float_as_int_2902() {
    for (literal, want) in [
        ("1.0", OwnedValue::Int(1)),
        ("1e2", OwnedValue::Int(100)),
        ("-0.0", OwnedValue::Int(0)),
        ("20000000000.0", OwnedValue::Int(20_000_000_000)),
        ("9223372036854775808.0", OwnedValue::Int(i64::MAX)),
        ("100000000000000000000", OwnedValue::Float(1e20)),
        ("1e19", OwnedValue::Float(1e19)),
        ("1e300", OwnedValue::Float(1e300)),
        ("2.5", OwnedValue::Float(2.5)),
        ("7", OwnedValue::Int(7)),
    ] {
        let got = OwnedValue::from_number_literal_plain(literal);
        assert_eq!(format!("{got:?}"), format!("{want:?}"), "{literal}");
    }
}

/// #3577: the cursor route's JSON scalars (`resolve_plain_sourced` with the
/// JSON flag) and the DOM route's (`from_number_literal_plain`) type every
/// literal alike -- they shared one rule in spirit and two copies in code
/// until the cursor route typed `2.0`, `1e2` and `-0.0` as floats -- and a
/// YAML document's whole float stays a float, as go-yaml has it.
#[test]
fn test_cursor_and_dom_routes_type_a_json_number_alike_3577() {
    use crate::yaml::{resolve_plain_sourced, ResolvedScalar};
    for literal in [
        "2.0",
        "-0.0",
        "0.0",
        "1e2",
        "-5.0",
        "20000000000.0",
        "9223372036854775808.0",
        "-9223372036854775808.0",
        "1e19",
        "1e20",
        "1e300",
        "2.5",
        "-0.5",
        "0",
        "-0",
        "3",
        "9223372036854775807",
    ] {
        let dom = OwnedValue::from_number_literal_plain(literal);
        let cursor = resolve_plain_sourced(literal, true);
        // Both print as `Int(n)` or `Float(f)`.
        assert_eq!(format!("{dom:?}"), format!("{cursor:?}"), "{literal}");
    }
    for literal in ["2.0", "1e2", "-0.0", "9223372036854775808.0"] {
        let is_float = matches!(
            resolve_plain_sourced(literal, false),
            ResolvedScalar::Float(_)
        );
        assert!(is_float, "{literal} is a float in a YAML document");
    }
}

/// Reads the single number `text` the way the reindex bridge's reparse
/// does: through an index built over bridge text
/// ([`JsonIndex::build_reindex`](crate::json::JsonIndex::build_reindex)),
/// then [`OwnedValue::from_json_number`] -- the only route under which a
/// bridge token decodes (#3034).
fn read_as_bridge_text<S: EvalSemantics>(text: &str) -> OwnedValue {
    let json = format!("[{text}]");
    let bytes = json.as_bytes();
    let index = crate::json::JsonIndex::build_reindex(bytes);
    let root = index.root(bytes);
    let crate::json::StandardJson::Number(n) = root.first_child().expect("one element").value()
    else {
        panic!("{text} is not a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion the calling test makes"
    };
    OwnedValue::from_json_number::<S>(&n)
}

/// #2902: the bridge's computed-float token materializes as a bare
/// `Float`, never as a `NumberLiteral` carrying the token's text, when
/// read back as bridge text -- exactly like the overflow sentinels
/// beside it.
#[test]
fn test_bridge_read_decodes_the_computed_float_token_2902() {
    for f in [1.0, -0.0, 0.5, 2e16, 5e-6] {
        let token = crate::json::validate::computed_float_token(f);
        let got = read_as_bridge_text::<JqSemantics>(&token);
        assert!(
            matches!(got, OwnedValue::Float(back) if back.to_bits() == f.to_bits()),
            "{token} materialized as {got:?}"
        );
    }
    // A genuine literal that merely ends in `e0` is still a literal.
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"1e0"),
        OwnedValue::from_number_literal::<JqSemantics>("1e0")
    );
    assert!(matches!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"1e0"),
        OwnedValue::NumberLiteral(_, _)
    ));
}

/// #1356: jq's number model reads a spelled integer only where a YAML document can hold one as
/// an integer (`0x1f`, `0o17`, and the `0x-54` yq's arithmetic writes); the underscore and
/// upper-case-prefix forms `tonumber` accepts in yq stay no number there.
#[test]
fn test_jq_mode_reads_only_yaml_resolvable_spelled_integers_1356() {
    for (text, number) in [("0x1f", 31), ("0o17", 15), ("0x-54", -84)] {
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>(text),
            OwnedValue::Int(number),
            "{text}"
        );
        assert_eq!(
            OwnedValue::from_number_literal::<YqSemantics>(text).to_json_yq(),
            number.to_string(),
            "{text}"
        );
    }
    for text in ["1_000", "0X10", "0x_1"] {
        assert_eq!(
            OwnedValue::from_number_literal::<JqSemantics>(text),
            OwnedValue::Null,
            "{text}"
        );
        let kept = matches!(
            OwnedValue::from_number_literal::<YqSemantics>(text),
            OwnedValue::NumberLiteral(NumberRepr::Int(_), _)
        );
        assert!(kept, "{text}");
    }
}

/// #2802: the bridge's spelling token reads back as the text it stands for, never as a
/// `NumberLiteral` carrying the token's digits -- and, until a spelled variant exists, as the
/// literal parse of that text. A document spelling the same bytes is no token (#3034).
#[test]
fn test_bridge_read_decodes_the_spelling_token_2802() {
    for (spelling, shape) in [("007", "7"), (".5", "0.5"), ("1e3", "1E+3"), ("~", "null")] {
        let token = crate::json::validate::spelling_token(spelling);
        let got = read_as_bridge_text::<YqSemantics>(&token);
        assert_eq!(got.to_json(), shape, "{spelling} -> {token} -> {got:?}");
        assert!(!format!("{got:?}").contains(&token), "{token}: {got:?}");
    }
}

/// #2802: a YAML integer written `0x1f` or `0o17` renders as the number in a message or a jq
/// -style echo, not as its text with the `0` read as an insignificant leading zero (`x1f`).
#[test]
fn test_jq_compat_format_reads_prefixed_integers_2802() {
    for (text, rendered) in [("0x1f", "31"), ("0o17", "15"), ("0x1e", "30"), ("007", "7")] {
        assert_eq!(format_number_jq_compat(text.as_bytes()), rendered, "{text}");
        assert_eq!(
            format_number_for_preview(text.as_bytes()),
            rendered,
            "{text}"
        );
    }
    // A prefix with nothing to read after it is best-effort text, never a panic.
    assert_ne!(format_number_jq_compat(b"0xzz"), "");
    // The message rendering of a spelled integer is the number.
    assert_eq!(
        OwnedValue::NumberLiteral(NumberRepr::Int(31), "0x1f".into())
            .number_str()
            .as_deref(),
        Some("31")
    );
    // Not a prefixed integer: an exponent form and a sign keep their ordinary reading.
    assert_eq!(format_number_jq_compat(b"1e3"), "1E+3");
    assert_eq!(format_number_jq_compat(b"+5"), "5");
}

/// jq compares a parsed NaN by instance (#3309): the same token is
/// equal, anything else -- another token, a computed NaN, yq's rule --
/// is not.
#[test]
fn test_nan_instance_equality_3309() {
    let a = OwnedValue::document_nan_instance(false, 0x1000);
    let a_again = OwnedValue::document_nan_instance(false, 0x1000);
    let b = OwnedValue::document_nan_instance(false, 0x1001);
    let computed = OwnedValue::Float(f64::NAN);
    // Same token: one instance, under jq's rule only.
    assert!(same_nan_instance(&a, &a_again));
    assert!(owned_value_eq::<JqSemantics>(&a, &a_again));
    assert!(owned_value_eq::<JqSemantics>(
        &OwnedValue::array_from(vec![a.clone()]),
        &OwnedValue::array_from(vec![a_again.clone()])
    ));
    // Different tokens, or a computed NaN on either side: never equal.
    assert!(!owned_value_eq::<JqSemantics>(&a, &b));
    assert!(!owned_value_eq::<JqSemantics>(&a, &computed));
    assert!(!owned_value_eq::<JqSemantics>(&computed, &computed));
    // Collapsing for arithmetic drops the identity.
    let plain = a.clone().into_plain_number();
    assert!(!owned_value_eq::<JqSemantics>(&plain, &plain.clone()));
    // yq's strict rule never consults it.
    assert!(!owned_value_eq::<YqSemantics>(&a, &a_again));
    // Fresh instances are distinct from each other and from addresses.
    let f1 = OwnedValue::fresh_nan_instance(false);
    let f2 = OwnedValue::fresh_nan_instance(false);
    assert!(owned_value_eq::<JqSemantics>(&f1, &f1.clone()));
    assert!(!owned_value_eq::<JqSemantics>(&f1, &f2));
    // Ordering is unchanged: NaN sorts below NaN, itself included.
    assert_eq!(
        jq_numeric_cmp(&a, &a_again),
        Some(core::cmp::Ordering::Less)
    );
    // It prints as any NaN, and the sign survives.
    assert_eq!(a.to_json(), "null");
    assert!(matches!(
        OwnedValue::document_nan_instance(true, 0x1000),
        OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if f.is_nan() && f.is_sign_negative()
    ));
}

/// jq's `jv_equal` answers `true` for one allocation before looking
/// inside it (#3069): two handles on one array or object holding a
/// computed NaN are equal in jq mode, at any depth. A structurally equal
/// copy is not, yq stays structural, and ordering never short-circuits.
#[test]
fn test_container_identity_short_circuits_jq_equality_3069() {
    let nan = OwnedValue::Float(f64::NAN);
    let array = OwnedValue::array_from(vec![nan.clone()]);
    let object = OwnedValue::object_from([("a".to_string(), nan.clone())]);
    for (value, copy) in [
        (&array, OwnedValue::array_from(vec![nan.clone()])),
        (
            &object,
            OwnedValue::object_from([("a".to_string(), nan.clone())]),
        ),
    ] {
        let handle = value.clone();
        assert!(owned_value_eq::<JqSemantics>(value, &handle));
        assert!(jq_identical::<JqSemantics>(value, &handle));
        // The shortcut applies below the root too: two wrappers sharing
        // one child compare equal through it.
        assert!(owned_value_eq::<JqSemantics>(
            &OwnedValue::array_from(vec![value.clone()]),
            &OwnedValue::array_from(vec![handle.clone()])
        ));
        // A copy with the same contents is a different allocation.
        assert!(!owned_value_eq::<JqSemantics>(value, &copy));
        assert!(!jq_identical::<JqSemantics>(value, &copy));
        // yq compares structurally: `.a == .a` on `a: [.nan]` is `false`.
        assert!(!owned_value_eq::<YqSemantics>(value, &handle));
        assert!(!jq_identical::<YqSemantics>(value, &handle));
        // Ordering has no identity check: `[nan] | . < .` is `true`.
        assert_eq!(
            crate::jq::eval::compare_values::<JqSemantics>(value, &handle),
            core::cmp::Ordering::Less
        );
    }
    // Scalars fall back to the parsed-NaN instance rule (#3309).
    assert!(!jq_identical::<JqSemantics>(&nan, &nan.clone()));
    let parsed = OwnedValue::document_nan_instance(false, 0x1000);
    assert!(jq_identical::<JqSemantics>(&parsed, &parsed.clone()));
    assert!(!jq_identical::<YqSemantics>(&parsed, &parsed.clone()));
}

/// The reindex and input bridges carry a parsed NaN's instance through
/// their text (#3309); a computed NaN still writes the plain sentinel.
#[test]
fn test_nan_instance_survives_the_bridges_3309() {
    let a = OwnedValue::document_nan_instance(true, 0x2468);
    for text in [
        a.to_json_for_reindex::<JqSemantics>().expect("in range"),
        a.to_json_input_bridge(),
    ] {
        assert!(text.starts_with(&format!("{NAN_SENTINEL}e")), "{text}");
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes()),
            OwnedValue::Null,
            "{text} is not user text"
        );
        let back = read_as_bridge_text::<JqSemantics>(&text);
        assert!(same_nan_instance(&a, &back), "{text}: {back:?}");
    }
    assert_eq!(
        OwnedValue::Float(f64::NAN)
            .to_json_for_reindex::<JqSemantics>()
            .expect("in range"),
        NAN_SENTINEL
    );
    // A token whose bits are not a tagged NaN is not a NaN token.
    for text in [
        format!("{NAN_SENTINEL}e{}", f64::NAN.to_bits()),
        format!("{NAN_SENTINEL}e1"),
        format!("{NAN_SENTINEL}e"),
        format!("{NAN_SENTINEL}e1x"),
        format!("{NAN_SENTINEL}e99999999999999999999999"),
    ] {
        assert_eq!(parse_nan_instance_token(text.as_bytes()), None, "{text}");
    }
}

/// A fresh parse re-keys every NaN it built, containers included, and
/// leaves a value without one untouched (#3309).
#[test]
fn test_with_fresh_nan_instances_rekeys_every_nan_3309() {
    let a = OwnedValue::document_nan_instance(false, 0x10);
    let mut fields = IndexMap::new();
    fields.insert("k".to_string(), a.clone());
    let value = OwnedValue::array_from(vec![
        a.clone(),
        OwnedValue::object_from(fields),
        OwnedValue::Int(1),
    ]);
    // Text that cannot spell a NaN is trusted to have made none.
    assert!(same_nan_instance(
        &value
            .clone()
            .with_fresh_nan_instances(b"[1]")
            .as_array()
            .expect("array")[0],
        &a
    ));
    let fresh = value.with_fresh_nan_instances(b"[NaN]");
    let items = fresh.as_array().expect("array");
    let nested = items[1].as_object().expect("object")["k"].clone();
    assert!(!same_nan_instance(&items[0], &a));
    assert!(!same_nan_instance(&nested, &a));
    assert!(!same_nan_instance(&items[0], &nested));
    assert_eq!(items[2], OwnedValue::Int(1));
    let plain = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
    assert_eq!(plain.clone().with_fresh_nan_instances(b"[nan]"), plain);
}

/// #3034: `from_number_bytes` reads user text, so the bridge's tokens are
/// ordinary malformed spans there -- `Null`, exactly like their nearest
/// non-token sibling spellings -- and only the bridge read
/// ([`read_as_bridge_text`]) decodes them. Neither side touches the
/// spellings jq itself reads as numbers.
#[test]
fn test_from_number_bytes_does_not_decode_bridge_tokens_3034() {
    let tokens = [
        NAN_SENTINEL.to_string(),
        INFINITY_SENTINEL.to_string(),
        NEG_INFINITY_SENTINEL.to_string(),
        crate::json::validate::computed_float_token(1.0),
        crate::json::validate::computed_float_token(-2.5e-7),
    ];
    for token in &tokens {
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(token.as_bytes()),
            OwnedValue::Null,
            "{token} as user text"
        );
        let got = read_as_bridge_text::<JqSemantics>(token);
        assert!(
            matches!(got, OwnedValue::Float(_)),
            "{token} as bridge text"
        );
    }
    for sibling in ["9e999e998", "8e999e998", "-8e999e998", "1e0e1"] {
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(sibling.as_bytes()),
            OwnedValue::Null,
            "{sibling}"
        );
    }
    // Signed tokens a `+` peel could expose stay user text too (#2877).
    for plus in ["+9e999e999", "+8e999e999", "+1e0e0"] {
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(plus.as_bytes()),
            OwnedValue::Null,
            "{plus}"
        );
    }
    // Real jq number spellings read identically on both routes, except
    // that a cursor read of a NaN spelling is a parse instance (#3309),
    // the same NaN once collapsed.
    for text in ["nan", "sNaN0"] {
        let read = read_as_bridge_text::<JqSemantics>(text);
        assert!(
            matches!(&read, OwnedValue::NumberLiteral(NumberRepr::Float(f), t) if f.is_nan() && &**t == "null"),
            "{text}: {read:?}"
        );
        assert!(
            matches!(read.into_plain_number(), OwnedValue::Float(f) if f.is_nan()),
            "{text}"
        );
    }
    for text in ["-Infinity", "+1.5", ".5", "007", "1.e5", "1e0"] {
        assert_eq!(
            format!("{:?}", read_as_bridge_text::<JqSemantics>(text)),
            format!(
                "{:?}",
                OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes())
            ),
            "{text}"
        );
    }
}

/// #3069: `bridge_provenance` places each container of a bridge document
/// by arithmetic over the source value (a node per value and per object
/// key, the `k`th opening at BP position `2k - depth`), never by reading
/// the document. This is the oracle for that arithmetic: over random
/// trees holding every scalar spelling the bridge writes (a computed and
/// a parsed NaN, both infinities, a computed float, literals, escaped
/// strings and keys, empty containers), the positions it computes are
/// exactly the index's own container positions in document order, and
/// every container it records as round-tripping is what a fresh walk of
/// that node builds.
#[cfg(feature = "std")]
#[test]
fn bridge_provenance_positions_match_the_index_3069() {
    use crate::json::light::JsonCursor;
    fn containers(c: JsonCursor<'_>, out: &mut Vec<(usize, OwnedValue)>) {
        if matches!(
            c.value(),
            crate::json::StandardJson::Array(_) | crate::json::StandardJson::Object(_)
        ) {
            let fresh = crate::jq::eval_generic::to_owned_cursor::<crate::jq::JqSemantics, _>(&c)
                .expect("bridge text decodes");
            out.push((c.bp_position(), fresh));
        }
        let mut child = c.first_child();
        while let Some(x) = child {
            containers(x, out);
            child = x.next_sibling();
        }
    }
    let mut seed: u64 = 0x3069;
    let mut next = move |n: u64| {
        seed = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (seed >> 33) % n
    };
    fn tree(depth: usize, next: &mut dyn FnMut(u64) -> u64) -> OwnedValue {
        let pick = if depth >= 4 { next(10) } else { next(13) };
        match pick {
            0 => OwnedValue::Null,
            1 => OwnedValue::Bool(next(2) == 0),
            2 => OwnedValue::Int(next(1000) as i64 - 500),
            3 => OwnedValue::Float(f64::NAN),
            4 => OwnedValue::Float(if next(2) == 0 {
                f64::INFINITY
            } else {
                f64::NEG_INFINITY
            }),
            5 => OwnedValue::Float(0.25 * next(9) as f64 + 0.1),
            6 => OwnedValue::NumberLiteral(NumberRepr::Int(7), "7".into()),
            7 => OwnedValue::NumberLiteral(NumberRepr::Float(1.5), "1.50".into()),
            8 => OwnedValue::String(["", "a", "q\"u", "\\", "\u{1}", "é"][next(6) as usize].into()),
            // A parsed NaN: the one scalar the bridge does not round-trip, so
            // the table records `None` for it and every container around it.
            9 => OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into()),
            10 | 11 => {
                OwnedValue::array_from((0..next(4)).map(|_| tree(depth + 1, next)).collect())
            }
            _ => OwnedValue::object_from(
                (0..next(4)).map(|i| (alloc::format!("k{i}\"{}", next(3)), tree(depth + 1, next))),
            ),
        }
    }
    for _ in 0..400 {
        let source = OwnedValue::array_from(vec![tree(0, &mut next), tree(1, &mut next)]);
        let doc = source
            .reindexed::<crate::jq::JqSemantics>()
            .expect("shallow");
        let mut actual = Vec::new();
        containers(doc.root(), &mut actual);
        let table = bridge_provenance::table_of(&source);
        assert_eq!(
            table.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            actual.iter().map(|(p, _)| *p).collect::<Vec<_>>(),
            "positions for {}",
            doc.text() // patchcov: coverage tolerate-line reason="failure message for the assertion this #3069 test exists to make"
        );
        for (position, recorded) in &table {
            let descended =
                crate::jq::eval::bridge_provenance_descend(&source, doc.root(), *position);
            assert_eq!(
                alloc::format!("{descended:?}"),
                alloc::format!("{recorded:?}"),
                "descent to {position} of {}",
                doc.text() // patchcov: coverage tolerate-line reason="failure message for the assertion this #3069 test exists to make"
            );
        }
        for ((position, recorded), (_, fresh)) in table.iter().zip(&actual) {
            if let Some(recorded) = recorded {
                assert!(
                    bridge_round_trip_eq(recorded, fresh),
                    "container at {position} of {}: {recorded:?} vs {fresh:?}",
                    doc.text() // patchcov: coverage tolerate-line reason="failure message for the assertion this #3069 test exists to make"
                );
            }
        }
    }
    // A parsed NaN is the one scalar the bridge does not round-trip
    // unchanged, so neither it nor any container around it is recorded.
    let parsed_nan = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into());
    let source = OwnedValue::array_from(vec![
        OwnedValue::array_from(vec![parsed_nan]),
        OwnedValue::array_from(vec![OwnedValue::Int(1)]),
    ]);
    let recorded: Vec<bool> = bridge_provenance::table_of(&source)
        .iter()
        .map(|(_, v)| v.is_some())
        .collect();
    assert_eq!(recorded, [false, false, true]);
}

/// #3069: with a bridge document live, a container read from any *other*
/// document -- one that keeps no provenance, like the input document or a
/// sibling's -- is read fresh, and a descent aimed at an object key's own
/// node (never a container's) finds nothing to share.
#[cfg(feature = "std")]
#[test]
fn bridge_provenance_ignores_other_documents_and_key_nodes_3069() {
    use crate::json::StandardJson;
    let source = OwnedValue::array_from(vec![OwnedValue::object_from([(
        "a".to_string(),
        OwnedValue::array_from(vec![OwnedValue::Int(1)]),
    )])]);
    let bridge = source
        .reindexed::<crate::jq::JqSemantics>()
        .expect("shallow");
    let other = source
        .reindexed_without_provenance::<crate::jq::JqSemantics>()
        .expect("shallow");
    assert!(bridge_provenance::active());

    let read = |doc: &ReindexedDoc| {
        crate::jq::eval::bridge_shared_for_value::<crate::jq::JqSemantics, _>(&doc.root().value())
    };
    assert!(matches!(bridge.root().value(), StandardJson::Array(_)));
    assert!(read(&bridge).is_some(), "the registered document shares");
    assert!(read(&other).is_none(), "an unregistered document does not");

    // The object's first child is its key `"a"`, ahead of the array.
    let table = bridge_provenance::table_of(&source);
    let (object, array) = (table[1].0, table[2].0);
    let key = object + 1;
    assert!(key < array);
    assert!(crate::jq::eval::bridge_provenance_descend(&source, bridge.root(), key).is_none());
    assert!(crate::jq::eval::bridge_provenance_descend(&source, bridge.root(), array).is_some());
}

/// #3491: an *empty* container of a bridge document shares its source
/// storage only when something can ask about the identity it buys -- an
/// `as` binding in scope, or a program that reads a variable in a
/// path-mode argument. With neither, the lookup (a binary search over
/// every container, then a refcount bump on cold storage) cost 5-8% on an
/// empty-heavy `-n input` corpus for nothing; a non-empty container
/// shares either way (#3069).
// The empty-container tag lives in a BP position's top bit (#3180): on a
// narrower target an empty list retains no cursor and never shares.
#[cfg(all(feature = "std", target_pointer_width = "64"))]
#[test]
fn bridge_provenance_of_an_empty_container_needs_something_to_ask_3491() {
    use crate::jq::eval_generic::{run_in_anchor_scope, AnchorScope};
    use crate::jq::expr::BindOrigin;
    let source = OwnedValue::array_from(vec![
        OwnedValue::array_from(vec![]),
        OwnedValue::object_from(Vec::<(String, OwnedValue)>::new()),
        OwnedValue::array_from(vec![OwnedValue::Int(1)]),
    ]);
    let doc = source
        .reindexed::<crate::jq::JqSemantics>()
        .expect("shallow");
    let read = |child: usize| {
        let value = doc.root().children().nth(child).expect("child").value();
        crate::jq::eval::bridge_shared_for_value::<crate::jq::JqSemantics, _>(&value)
    };
    assert!(!crate::jq::eval_generic::embed_table_active());

    // Nothing can ask: no binding, and no variable in a path argument.
    run_in_anchor_scope(AnchorScope::Off, || {
        assert!(read(0).is_none(), "an empty array is read fresh");
        assert!(read(1).is_none(), "an empty object is read fresh");
        assert!(read(2).is_some(), "a non-empty array still shares");
    });

    // A resolver may certify a marker, or no entry point decided.
    for scope in [AnchorScope::On, AnchorScope::Unknown] {
        run_in_anchor_scope(scope, || {
            assert!(read(0).is_some(), "{scope:?}: an empty array shares");
            assert!(read(1).is_some(), "{scope:?}: an empty object shares");
        });
    }

    // A binding is in scope, whatever the program reads.
    let origin = BindOrigin::Node {
        node: usize::MAX,
        document: usize::MAX,
    };
    let mut bound = OwnedValue::array_from(vec![]);
    let _guard = crate::jq::eval_generic::embed_table_push::<crate::jq::JqSemantics>(
        Some(&origin),
        &mut bound,
    )
    .expect("a container binding is registered");
    run_in_anchor_scope(AnchorScope::Off, || {
        assert!(
            matches!(read(0), Some(OwnedValue::Array(shared)) if shared.is_empty()),
            "an empty array shares while a binding is in scope"
        );
        assert!(
            matches!(read(1), Some(OwnedValue::Object(shared)) if shared.is_empty()),
            "an empty object shares while a binding is in scope"
        );
    });
}

/// [`OwnedValue::input_bridge_doc`] is the exact `to_json_input_bridge` +
/// `JsonIndex::build_reindex` pair `evaluate_input_streaming`
/// (`src/bin/succinctly/jq_runner.rs`) used to spell out by hand, bundled
/// so the flag can't be forgotten (#3034): `text()` is the same string
/// `to_json_input_bridge` alone would have produced, and a cursor over
/// `root()` decodes the bridge's tokens the same way
/// [`reindexed`](OwnedValue::reindexed)'s does.
#[test]
fn test_input_bridge_doc_pairs_bridge_text_with_its_flagged_index_3034() {
    let input = OwnedValue::array_from(vec![OwnedValue::Float(f64::NAN), OwnedValue::Int(1)]);
    let doc = input.input_bridge_doc();
    assert_eq!(doc.text(), input.to_json_input_bridge());

    let mut children = doc.root().children();
    let crate::json::StandardJson::Number(nan) = children.next().expect("nan element").value()
    else {
        panic!("expected a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion this #3034 test exists to make"
    };
    assert!(nan.as_f64().is_ok_and(f64::is_nan));

    let crate::json::StandardJson::Number(one) = children.next().expect("int element").value()
    else {
        panic!("expected a number"); // patchcov: coverage tolerate-line reason="failure message for the assertion this #3034 test exists to make"
    };
    assert_eq!(one.bridge_value(), None, "1 is not a bridge token");
    assert_eq!(one.as_f64(), Ok(1.0));
}

/// #2877: decNumber's special values materialize as the same bare
/// `Float` the `nan`/`infinite` builtins produce -- never a
/// `NumberLiteral` carrying the word -- and a leading `+` stores the
/// *unsigned* text, composing with every lenient escape. Rows captured
/// from jq 1.7.1 (`printf '[%s]' | jq -c '.[0] | [., type, isnan]'`).
#[test]
fn test_from_number_bytes_reads_decnumber_specials_and_leading_plus_2877() {
    for word in [
        "nan", "NaN", "-nan", "+nan", "nan0", "sNaN", "SNAN0", "-sNaN",
    ] {
        assert!(
            matches!(OwnedValue::from_number_bytes::<JqSemantics>(word.as_bytes()), OwnedValue::Float(f) if f.is_nan()),
            "{word}"
        );
    }
    // #7469: an infinity is decNumber's literal, which compares past every finite literal.
    for (word, negative) in [
        ("inf", false),
        ("Infinity", false),
        ("iNfInItY", false),
        ("+inf", false),
        ("-inf", true),
        ("-Infinity", true),
    ] {
        let read = OwnedValue::from_number_bytes::<JqSemantics>(word.as_bytes());
        assert_eq!(read, OwnedValue::parsed_infinity(negative), "{word}");
        assert!(
            matches!(&read, OwnedValue::NumberLiteral(NumberRepr::Float(f), text)
                if f.is_infinite() && f.is_sign_negative() == negative && is_parsed_infinity(*f, text)),
            "{word}"
        );
        let past_dbl_max = OwnedValue::from_number_bytes::<JqSemantics>(if negative {
            b"-1e1000"
        } else {
            b"1e1000"
        });
        let expected = if negative {
            core::cmp::Ordering::Less
        } else {
            core::cmp::Ordering::Greater
        };
        assert_eq!(
            jq_numeric_cmp(&read, &past_dbl_max),
            Some(expected),
            "{word}"
        );
        let computed = OwnedValue::Float(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
        assert_eq!(
            jq_numeric_cmp(&read, &computed),
            Some(core::cmp::Ordering::Equal),
            "{word}"
        );
        assert_eq!(
            format_number_jq_compat(word.as_bytes()),
            infinite_float_preview_text(negative)
        );
    }
    // yq's number model keeps the bare double.
    assert_eq!(
        OwnedValue::from_number_bytes::<YqSemantics>(b"Infinity"),
        OwnedValue::Float(f64::INFINITY)
    );
    // `+X` is `X`, stored unsigned: the strict grammar and the three
    // lenient escapes (leading dot, leading zero, trailing dot before
    // an exponent) each hold through the peel, and compose.
    for (signed, unsigned) in [
        ("+1", "1"),
        ("+0", "0"),
        ("+01", "01"),
        ("+.5", ".5"),
        ("+1.500", "1.500"),
        ("+1e400", "1e400"),
        ("+1.e5", "1.e5"),
        ("+.5e3", ".5e3"),
        ("+007.e5", "007.e5"),
    ] {
        let got = OwnedValue::from_number_bytes::<JqSemantics>(signed.as_bytes());
        assert_eq!(
            got,
            OwnedValue::from_number_literal::<JqSemantics>(unsigned),
            "{signed}"
        );
        assert!(matches!(got, OwnedValue::NumberLiteral(..)), "{signed}");
        assert_eq!(
            got.to_json(),
            OwnedValue::from_number_bytes::<JqSemantics>(unsigned.as_bytes()).to_json(),
            "`+X` must print as `X`: {signed}"
        );
    }
    // The peel never reaches the bridge-token checks: user text spelling
    // a token with a `+` in front degrades exactly as `+1.2.3` does
    // (#966's `null`), never to a NaN, an infinity or a computed float.
    for text in ["+9e999e999", "+8e999e999", "+1e0e0", "+1.2.3"] {
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes()),
            OwnedValue::Null,
            "{text}"
        );
    }
    // A bare trailing dot is the lossy fallback in both spellings (jq
    // prints `5` for `[5.]` and `[+5.]` alike).
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"+5."),
        OwnedValue::from_number_bytes::<JqSemantics>(b"5.")
    );
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"+5.").to_json(),
        "5"
    );
    // Not decNumber's words: the lossy fallback, as before.
    for text in ["nanx", "inf1", "infinity1", "+", "+-1", "nope"] {
        assert_eq!(
            OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes()),
            OwnedValue::Null,
            "{text}"
        );
    }
}

/// #3222: `number_span_decodes` is the index's test for "this nested
/// span is a number", and a span it refuses becomes an `Error` the
/// readers raise. It must refuse exactly what the funnel reads as
/// `null`, in both modes: refusing more would raise on a number jq
/// reads, refusing less would leave a `null` the funnel still makes up.
/// Every span over the greedy class `[0-9.eE+-]` up to six bytes (the
/// shapes `nested_number_span` can capture), the decNumber words, and
/// 18+-digit spans (jq mode's own decimal reader, #2936).
#[test]
fn number_span_decodes_agrees_with_from_number_bytes_3222() {
    fn check(text: &[u8]) {
        let decodes = crate::json::validate::number_span_decodes(text);
        for (mode, value) in [
            ("jq", OwnedValue::from_number_bytes::<JqSemantics>(text)),
            ("yq", OwnedValue::from_number_bytes::<YqSemantics>(text)),
        ] {
            assert_eq!(
                decodes,
                value != OwnedValue::Null,
                "{mode} {:?}",
                String::from_utf8_lossy(text) // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is a panic-message format argument for the #3222 sweep's own assertion, only evaluated if the assert's own condition is false (#3222)"
            );
        }
    }
    const CLASS: &[u8] = b"019.eE+-";
    let mut frontier: Vec<Vec<u8>> = vec![Vec::new()];
    for _ in 0..6 {
        let mut next = Vec::with_capacity(frontier.len() * CLASS.len());
        for prefix in &frontier {
            for &b in CLASS {
                let mut span = prefix.clone();
                span.push(b);
                check(&span);
                next.push(span);
            }
        }
        frontier = next;
    }
    for word in [
        "nan",
        "NaN",
        "-nan",
        "+nan",
        "sNaN0",
        "inf",
        "-Infinity",
        "+inf",
        "nanx",
        "inf1",
    ] {
        check(word.as_bytes());
    }
    let long = "123456789012345678901";
    for tail in ["", ".5", "e5", "e", ".2.3", "e5e5", "."] {
        check(format!("{long}{tail}").as_bytes());
        check(format!("-{long}{tail}").as_bytes());
        check(format!("0.{long}{tail}").as_bytes());
    }
}

/// #2877: the input bridge writes a bare non-finite `Float` as the
/// reindex tokens (the same ones `to_json_for_reindex` uses) and is
/// otherwise `to_json`: a preserved literal keeps its full spelling with
/// no length cap, and a finite float takes jq's display form.
#[test]
fn test_to_json_input_bridge_keeps_nonfinite_floats_readable_2877() {
    let nan = OwnedValue::Float(f64::NAN).to_json_input_bridge();
    let inf = OwnedValue::Float(f64::INFINITY).to_json_input_bridge();
    let neg = OwnedValue::Float(f64::NEG_INFINITY).to_json_input_bridge();
    assert_eq!(nan, NAN_SENTINEL);
    assert_eq!(inf, INFINITY_SENTINEL);
    assert_eq!(neg, NEG_INFINITY_SENTINEL);
    for token in [&nan, &inf, &neg] {
        let back = read_as_bridge_text::<JqSemantics>(token);
        assert!(
            matches!(back, OwnedValue::Float(_)),
            "{token} must read back as a bare Float, got {back:?}"
        );
    }
    // `to_json` still substitutes for output.
    assert_eq!(OwnedValue::Float(f64::NAN).to_json(), "null");
    assert_eq!(
        OwnedValue::Float(f64::INFINITY).to_json(),
        "1.7976931348623157e+308"
    );
    // Everything finite is `to_json`, uncapped: a 300-digit literal
    // survives where `to_json_for_reindex` would have re-rendered it.
    let long = format!("1{}", "0".repeat(300));
    let value = OwnedValue::array_from(vec![
        OwnedValue::from_number_literal::<JqSemantics>(&long),
        OwnedValue::from_number_literal::<JqSemantics>("1.500"),
        OwnedValue::Int(7),
        OwnedValue::Float(0.5),
        OwnedValue::Null,
    ]);
    assert_eq!(value.to_json_input_bridge(), value.to_json());
    assert!(value.to_json_input_bridge().contains(&long));
    assert_ne!(
        value.to_json_for_reindex::<JqSemantics>().unwrap(),
        value.to_json_input_bridge()
    );
}

/// #2438: the document boundary bakes yq's own decimal spelling into a
/// float that has no source literal left, but only past yq's
/// scientific-notation threshold -- inside the everyday range the value
/// stays a bare `Float`, which is what keeps `!!float 2 | tostring`
/// answering `2` rather than `2.0` (#1090/#1176).
#[test]
fn test_from_document_float_records_provenance_only_past_the_threshold() {
    assert_eq!(
        OwnedValue::from_document_float(1e20),
        OwnedValue::from_number_literal::<JqSemantics>("100000000000000000000.0")
    );
    assert_eq!(
        OwnedValue::from_document_float(1e-5),
        OwnedValue::from_number_literal::<JqSemantics>("0.00001")
    );
    // Everyday magnitudes, and non-finite values (which have no decimal
    // spelling at all), stay bare.
    for f in [2.0, 0.5, -1.0, 99999.0, 0.0, f64::NAN, f64::INFINITY] {
        assert!(
            matches!(OwnedValue::from_document_float(f), OwnedValue::Float(_)),
            "expected a bare Float for {f}"
        );
    }
}

/// #2902: the bridge writes a bare finite `Float` as the computed-float
/// token in *both* modes -- no display spelling at all, so the reparse
/// cannot mistake it for a document literal. This used to pin each
/// mode's own display threshold here (#2438/#2456), which is exactly
/// what let `[0.5+0.5] | .[0] | tostring` come back as the literal `1.0`.
#[test]
fn test_to_json_for_reindex_writes_a_computed_float_as_the_token_2902() {
    for f in [1e20, 2.0, 1e10, -0.5] {
        let token = crate::json::validate::computed_float_token(f);
        assert_eq!(
            OwnedValue::Float(f)
                .to_json_for_reindex::<YqSemantics>()
                .unwrap(),
            token
        );
        assert_eq!(
            OwnedValue::Float(f)
                .to_json_for_reindex::<JqSemantics>()
                .unwrap(),
            token
        );
    }
}

/// #2902: the invariant the fix rests on -- serialize-and-reparse hands
/// back the same *representation* it was given, in both modes: a bare
/// `Float` stays bare (never a `NumberLiteral` carrying the bridge's
/// spelling), a `NumberLiteral` keeps its text verbatim, and an `Int`
/// takes its one spelling.
#[test]
fn test_reindex_round_trip_keeps_float_and_literal_apart_2902() {
    // Per-value, mirroring the two sibling tests above (token-writing,
    // token-decoding) rather than re-deriving their composition through
    // a hand-rolled `JsonIndex`/`StandardJson::Array` walk:
    // `to_json_for_reindex_at_depth`'s `Array` arm serializes each
    // element independently and `JsonIndex` parses each number span
    // independently too, so wrapping these six values in an array and
    // walking a real index would prove nothing this per-value round
    // trip through the bridge read (`read_as_bridge_text`) doesn't
    // already cover.
    let cases: &[(OwnedValue, &str)] = &[
        (OwnedValue::Float(1.0), "Float(1.0)"),
        (
            OwnedValue::from_number_literal::<YqSemantics>("1.0"),
            "NumberLiteral(Float(1.0), \"1.0\")",
        ),
        // #6275: jq's number model writes a bare `Int` as a computed-integer token and
        // reads it back bare; yq's has no such token, so it comes back as its digits.
        (OwnedValue::Int(1), "Int(1)"),
        (OwnedValue::Float(2e16), "Float(2e16)"),
        (
            OwnedValue::from_number_literal::<YqSemantics>("2e16"),
            "NumberLiteral(Float(2e16), \"2e16\")",
        ),
        (OwnedValue::Float(-0.0), "Float(-0.0)"),
    ];
    for (value, want) in cases {
        for json in [
            value.to_json_for_reindex::<YqSemantics>().unwrap(),
            value.to_json_for_reindex::<JqSemantics>().unwrap(),
        ] {
            let round_tripped = read_as_bridge_text::<YqSemantics>(&json);
            let want = match (value, json.ends_with("e0e1")) {
                (OwnedValue::Int(n), false) => format!("NumberLiteral(Int({n}), \"{n}\")"),
                _ => (*want).to_string(),
            };
            assert_eq!(format!("{round_tripped:?}"), want, "{value:?} -> {json}");
        }
    }
}

/// #2456: `jq_bare_float_display`'s digit-count threshold
/// (`decpt <= -4 || decpt > ndigits + 15`), pinned directly against real
/// jq 1.7.1 (`echo null | jq -cn '1 * <value>'`) across both boundary
/// crossings and several multi-digit mantissas at each. `1e15`/`1e16`
/// and `1e-4`/`1e-5` are the exact boundary and its first crossing;
/// `9.99999999999999e15` (16-digit mantissa, one digit short of rounding
/// up to `1e16`) pins that the threshold reads the shortest-round-trip
/// digit count, not the source magnitude alone.
#[test]
fn test_jq_float_scientific_threshold_matches_pinned_oracle_2456() {
    for (f, want) in [
        (1e15, "1000000000000000"),
        (1e16, "1e+16"),
        (1e17, "1e+17"),
        (1.5e15, "1500000000000000"),
        (1.5e16, "15000000000000000"),
        (1.5e17, "1.5e+17"),
        (1.23456e17, "123456000000000000"),
        (1.23456e18, "1234560000000000000"),
        (9.99999999999999e15, "9999999999999990"),
        (1e-4, "0.0001"),
        (1e-5, "1e-05"),
        (1e-6, "1e-06"),
        (0.0, "0"),
    ] {
        let expect_scientific = want.contains('e');
        assert_eq!(
            jq_float_is_scientific(f),
            expect_scientific,
            "jq_float_is_scientific for {f:e}"
        );
        assert_eq!(jq_bare_float_display(f), want, "for {f:e}");
        let neg = -f;
        assert_eq!(
            jq_bare_float_display(neg),
            format!("-{want}"),
            "for {neg:e}"
        );
    }
}

/// #2542: exact-tie regression coverage for
/// `correct_shortest_decimal_tiebreak`. Bit patterns are pulled directly
/// from this issue's own live differential fuzz against `/usr/bin/jq`
/// 1.7.1 (not hand-picked): each is an `f64` whose exact value sits
/// precisely halfway between two same-length decimal candidates, where
/// Rust's `to_string()` rounds away from zero (picking the odd-last-
/// digit candidate) but real jq rounds to the even-last-digit one
/// instead.
#[test]
fn test_jq_bare_float_display_matches_pinned_oracle_on_exact_decimal_ties_2542() {
    // The issue's own repro: computed (`1.0 * ...`), not a literal
    // spelling, so it goes through `jq_bare_float_display` rather than
    // surviving as a preserved `NumberLiteral`.
    assert_eq!(
        jq_bare_float_display(1.0 * 98617071468694.62),
        "98617071468694.62"
    );

    // A genuine tie where Rust's away-from-zero rounding picks the odd
    // digit and jq picks the even one instead.
    assert_eq!(
        jq_bare_float_display(f64::from_bits(4835468311736399337)),
        "1902377798806906.2"
    );
    // Sign is preserved through the same correction.
    assert_eq!(
        jq_bare_float_display(f64::from_bits(14059807101970956629)),
        "-2144066143752277.2"
    );

    // The *scientific* branch shares the identical bug (both `{f:e}`
    // and `f.to_string()` are `core::num::flt2dec` underneath) --
    // `2.9802322387695313e-8` is one ULP off `2^-25`'s own exact
    // `...3125e-8` midpoint. Real jq prints the even mantissa digit
    // (`...12e-08`); this was left uncorrected until this fix's
    // scientific-branch extension (code review, PR #2629).
    assert_eq!(
        jq_bare_float_display(1.0 * 2.9802322387695313e-8),
        "2.9802322387695312e-08"
    );
}

/// #2542 regression guard: a same-length decimal neighbor round-tripping
/// to the same `f64` does *not* by itself mean a tie. This value's own
/// shortest representation ends in an odd digit yet is still strictly
/// *closer* to the exact value than its decremented (even-digit)
/// neighbor, which also happens to round-trip. A naive "decrement
/// whenever the round-trip check passes" fix (rejected during this
/// issue's investigation, after it was found to mis-correct 19 of 200
/// sampled doubles this way) would corrupt this value; the exact-
/// midpoint integer arithmetic must leave it untouched.
#[test]
fn test_jq_bare_float_display_leaves_near_tie_neighbor_untouched_2542() {
    assert_eq!(
        jq_bare_float_display(f64::from_bits(4577877559773840490)),
        "0.011664173087100067"
    );
}

/// #7730: `2^-24` is the exact midpoint of `...062e-08` and `...063e-08`, but the double below
/// it is half as far away as the one above, so only `...063e-08` reads back, and jq 1.7.1 and
/// 1.8.2 print it. `2^-25`, the tie #2542 pinned, keeps the even digit: its lower candidate
/// is close enough. Every power of two and its neighbours up to two ulps either side, in
/// both signs, print text that reads back as the same double.
#[test]
fn test_jq_bare_float_display_reads_back_at_a_power_of_two_7730() {
    let p24 = 2f64.powi(-24);
    assert_eq!(jq_bare_float_display(p24), "5.960464477539063e-08");
    assert_eq!(jq_bare_float_display(-p24), "-5.960464477539063e-08");
    assert_eq!(jq_bare_float_display(p24 / 2.0), "2.9802322387695312e-08");
    let mut checked = 0;
    for exp_bits in 1u64..0x7FF {
        let power = exp_bits << 52;
        for bits in power.saturating_sub(2)..=power + 2 {
            for f in [f64::from_bits(bits), -f64::from_bits(bits)] {
                if !f.is_finite() || f == 0.0 {
                    continue;
                }
                let text = jq_bare_float_display(f);
                assert_eq!(text.parse::<f64>(), Ok(f), "{f:e} printed {text}");
                checked += 1;
            }
        }
    }
    assert!(checked > 20_000);
}

#[test]
fn test_format_int_and_write_jq_bare_float() {
    let mut buf = [0u8; 20];
    for n in [
        i64::MIN,
        -100_000,
        -100,
        -10,
        -9,
        -1,
        0,
        1,
        9,
        10,
        99,
        100,
        i64::MAX,
    ] {
        let got = core::str::from_utf8(format_i64_bytes(n, &mut buf)).unwrap();
        assert_eq!(got, n.to_string(), "i64 {n}");
    }
    for n in [0u64, 1, 9, 10, 99, 100, 9999, u64::MAX] {
        let got = core::str::from_utf8(format_u64_bytes(n, &mut buf)).unwrap();
        assert_eq!(got, n.to_string(), "u64 {n}");
    }
    for f in [
        0.0,
        -0.0,
        1.0,
        -1.0,
        core::f64::consts::PI,
        0.0001,
        -0.0001,
        0.00001,
        1e15,
        1e16,
        1e100,
        -1e-100,
        1.0 * 98617071468694.62,
        1.0 * 2.9802322387695313e-8,
    ] {
        let mut streamed = String::new();
        write_jq_bare_float(&mut streamed, f).unwrap();
        assert_eq!(streamed, jq_bare_float_display(f), "f={f:e}");
    }
}

/// #7730: the gap test itself, at the two ties next to the boundary (`q` and `e` of `2^-24`
/// and `2^-25`), and `None` where a power does not fit.
#[test]
fn test_lower_tie_candidate_round_trips_7730() {
    assert_eq!(lower_tie_candidate_round_trips(-76, -23), Some(false));
    assert_eq!(lower_tie_candidate_round_trips(-77, -24), Some(true));
    assert_eq!(lower_tie_candidate_round_trips(0, 400), None);
}

/// #4915: the `5^k | 2n - 1` prefilter only skips the exact-midpoint check where no tie is
/// possible, so the correction answers exactly what the unfiltered check does -- over the
/// non-scientific and scientific spellings, genuine ties included.
#[test]
fn test_tiebreak_shortcut_agrees_with_the_exact_check_4915() {
    #[allow(clippy::many_single_char_names)] // the notation of `correct_shortest_decimal_tiebreak`, copied unfiltered
    fn reference(f: f64, s: String, extra_exp10: i64) -> String {
        let Some(&last_byte) = s.as_bytes().last() else {
            return s;
        };
        if !last_byte.is_ascii_digit() || (last_byte - b'0').is_multiple_of(2) {
            return s;
        }
        let (_, magnitude) = strip_leading_sign(&s);
        let (int_part, frac_part) = magnitude.split_once('.').unwrap_or((magnitude, ""));
        let Some(n) = int_part
            .bytes()
            .chain(frac_part.bytes())
            .try_fold(0u128, |acc, b| {
                acc.checked_mul(10)?.checked_add(u128::from(b - b'0'))
            })
        else {
            return s;
        };
        let q = extra_exp10 - frac_part.len() as i64;
        let bits = f.to_bits() & 0x7FFF_FFFF_FFFF_FFFF;
        let exp_bits = (bits >> 52) & 0x7FF;
        if exp_bits == 0 {
            return s;
        }
        let m = u128::from((bits & 0xF_FFFF_FFFF_FFFF) | (1u64 << 52));
        let e = i64::try_from(exp_bits).unwrap() - 1023 - 52;
        match is_exact_midpoint(m, e, q, n) {
            Some(true) => {
                let mut corrected = s.clone().into_bytes();
                *corrected.last_mut().unwrap() = last_byte - 1;
                let corrected = String::from_utf8(corrected).unwrap();
                // #7730: by parsing, where the function under test reasons about the gaps.
                let reads_back = format!("{corrected}e{extra_exp10}").parse::<f64>() == Ok(f);
                if reads_back {
                    corrected
                } else {
                    s
                }
            }
            _ => s,
        }
    }
    let mut values: Vec<f64> = Vec::new();
    for k in 0..200 {
        let k = f64::from(k);
        values.push(k + 0.5);
        values.push(k / 8.0);
        values.push(k * 1e-3 + 0.0005);
        values.push((2.0f64).powi(k as i32 - 60) * 3.0);
        // #7730: powers of two, `2^-24` among them.
        values.push((2.0f64).powi(k as i32 - 100));
    }
    let mut state = 0xD1B5_4A32_D192_ED03_u64;
    for _ in 0..30_000 {
        state = state
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        let f = f64::from_bits(state);
        if f.is_finite() {
            values.push(f);
        }
        values.push(((state >> 40) as f64) / 10f64.powi(((state >> 8) % 10) as i32));
    }
    let mut ties = 0;
    for f in values {
        if !f.is_finite() {
            continue;
        }
        let plain = f.to_string();
        let fast = correct_shortest_decimal_tiebreak(f, plain.clone(), 0);
        let slow = reference(f, plain.clone(), 0);
        assert_eq!(fast, slow, "{f:e}");
        ties += usize::from(fast != plain);
        let sci = format!("{f:e}");
        if let Some((mantissa, exp)) = sci.split_once('e') {
            let exp: i64 = exp.parse().unwrap();
            assert_eq!(
                correct_shortest_decimal_tiebreak(f, mantissa.to_string(), exp),
                reference(f, mantissa.to_string(), exp),
                "{f:e}"
            );
        }
    }
    assert!(
        ties > 0,
        "the sample must contain genuine ties to mean anything"
    );
}

/// #2542: `correct_shortest_decimal_tiebreak`'s three early bail-outs
/// (empty `s`, an `n` too wide for `u128`, and a subnormal `f`) are all
/// unreachable from its one real call site in `jq_bare_float_display` --
/// `f.to_string()` never returns an empty string, the digit string it
/// produces always parses back as `u128` (its own shortest round-trip
/// length is far below `u128::MAX`'s ~39 digits), and the caller only
/// ever reaches this function on the non-scientific branch, whose own
/// threshold keeps `f` far above the subnormal range. Called directly
/// here (bypassing those real-world guarantees on purpose) so the
/// defensive branches are covered as the safety net they are, not left
/// as dead code.
#[test]
fn test_correct_shortest_decimal_tiebreak_defensive_bailouts_2542() {
    // Empty `s`: nothing to look at, return it unchanged.
    assert_eq!(correct_shortest_decimal_tiebreak(1.0, String::new(), 0), "");

    // `n` too wide for `u128` (`u128::MAX` is a 39-digit number; this is
    // 60), ending in an odd digit so it reaches the parse attempt at all.
    let too_wide = "9".repeat(59) + "1";
    assert_eq!(
        correct_shortest_decimal_tiebreak(1.0, too_wide.clone(), 0),
        too_wide
    );

    // Subnormal `f` (exponent field all-zero) with a hand-built odd-
    // ending digit string -- `correct_shortest_decimal_tiebreak` never
    // inspects whether `s` actually spells `f`'s own value before this
    // check, so any odd-ending string reaches the subnormal bail-out.
    let subnormal = f64::from_bits(1); // smallest positive subnormal
    assert_eq!(
        correct_shortest_decimal_tiebreak(subnormal, "1.1".to_string(), 0),
        "1.1"
    );
}

/// #2542: `is_exact_midpoint` directly, at the (m, e, q, n) level --
/// `m`/`e` derived by hand from `f64::from_bits(4835468311736399337)`
/// (`1902377798806906.2`, one of this issue's confirmed exact ties) so
/// the true/false branches are pinned independently of the string
/// parsing `correct_shortest_decimal_tiebreak` wraps around this.
#[test]
fn test_is_exact_midpoint_true_and_false_2542() {
    // `n` is Rust's actual (odd-ending, away-from-zero) digit string
    // `19023777988069063` -- i.e. `1902377798806906.3`, the candidate
    // `correct_shortest_decimal_tiebreak` decrements to jq's
    // `1902377798806906.2` -- not the already-corrected even answer.
    // `q = -1` matches a plain decimal spelling with 1 fractional digit
    // (`extra_exp10 = 0`, `k = 1`).
    let (m, e, q, n) = (
        7_609_511_195_227_625u128,
        -2i64,
        -1i64,
        19_023_777_988_069_063u128,
    );
    assert_eq!(is_exact_midpoint(m, e, q, n), Some(true));
    // One further from the midpoint in either direction is no longer tied.
    assert_eq!(is_exact_midpoint(m, e, q, n + 1), Some(false));
    assert_eq!(is_exact_midpoint(m, e, q, n - 1), Some(false));
}

/// #2542: `is_exact_midpoint` covers the scientific-mantissa shape too
/// (`extra_exp10 != 0`), not just the plain-decimal one above -- this is
/// exactly the shape [`jq_bare_float_display`]'s scientific branch and
/// [`crate::yaml::format_float_yq_with`]'s scientific branch both feed
/// it. Derived from `f = 2.9802322387695313e-8` (`2^-25`, one bit off
/// `2^-25`'s exact `...3125e-8` midpoint) -- live-confirmed against
/// `/usr/bin/jq` 1.7.1 (`1.0 * 2.9802322387695313e-8` prints
/// `2.9802322387695312e-08`, the even mantissa digit) and against
/// `jq_bare_float_display` itself in
/// `test_jq_bare_float_display_matches_pinned_oracle_on_exact_decimal_ties_2542`.
#[test]
#[allow(clippy::many_single_char_names)] // `f`/`m`/`e` match is_exact_midpoint's own notation
fn test_is_exact_midpoint_scientific_mantissa_shape_2542() {
    let f = 2.9802322387695313e-8_f64;
    let bits = f.to_bits();
    let m = u128::from((bits & 0xF_FFFF_FFFF_FFFF) | (1u64 << 52));
    let e = i64::try_from((bits >> 52) & 0x7FF).unwrap() - 1023 - 52;
    // Mantissa "2.9802322387695313" (17 sig figs, 16 fractional digits),
    // scientific exponent -8: `q = extra_exp10 - k = -8 - 16 = -24`.
    let (q, n) = (-24i64, 29_802_322_387_695_313u128);
    assert_eq!(is_exact_midpoint(m, e, q, n), Some(true));
    assert_eq!(is_exact_midpoint(m, e, q, n + 1), Some(false));
}

/// #2542: every `checked_*` fallback in `is_exact_midpoint` returns
/// `None` (never panics, never guesses) once an intermediate product
/// can't fit `u128` -- exercised directly here since none of these
/// magnitudes arise from any real caller's own domain (no caller passes
/// `q`/`e` this large in practice).
#[test]
fn test_is_exact_midpoint_overflow_is_none_not_a_panic_2542() {
    // `5u128.checked_pow(-q)` overflows once `-q` exceeds ~55.
    assert_eq!(is_exact_midpoint(1, 0, -100, 1), None);
    // `2u128.checked_pow(exp2)` overflows for a large positive `exp2`.
    assert_eq!(is_exact_midpoint(1, 200, 0, 1), None);
    // ...and for a large negative `exp2` (the `-exp2` branch).
    assert_eq!(is_exact_midpoint(1, -1000, 0, 1), None);
}

#[test]
fn test_to_json_for_reindex_preserves_nan() {
    // NaN has no natural JSON-number spelling, so `to_json_for_reindex`
    // must emit the reserved sentinel instead of falling back to
    // `to_json`'s "null" substitution (#472).
    assert_eq!(
        OwnedValue::Float(f64::NAN)
            .to_json_for_reindex::<JqSemantics>()
            .unwrap(),
        NAN_SENTINEL
    );
    let lit = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), "nan".into());
    assert_eq!(
        lit.to_json_for_reindex::<JqSemantics>().unwrap(),
        NAN_SENTINEL
    );
}

/// #1083/#1087: the infinity sentinel must be as collision-safe as
/// `NAN_SENTINEL` already is -- unparseable as an ordinary number, so it
/// can never be mistaken for a *valid* document literal, yet still
/// recoverable via [`is_infinity_sentinel`] once reparsed as bridge
/// text. A document spelling it is a malformed number, not the sentinel
/// (#3034): provenance, not spelling, decides.
#[test]
fn test_infinity_sentinel_is_unparseable_but_recoverable_1087() {
    assert!(INFINITY_SENTINEL.parse::<f64>().is_err());
    assert!(INFINITY_SENTINEL.parse::<i64>().is_err());
    assert!(NEG_INFINITY_SENTINEL.parse::<f64>().is_err());
    assert!(NEG_INFINITY_SENTINEL.parse::<i64>().is_err());

    assert_eq!(
        is_infinity_sentinel(INFINITY_SENTINEL.as_bytes()),
        Some(false)
    );
    assert_eq!(
        is_infinity_sentinel(NEG_INFINITY_SENTINEL.as_bytes()),
        Some(true)
    );
    assert_eq!(is_infinity_sentinel(b"1e400"), None);
    assert_eq!(is_infinity_sentinel(NAN_SENTINEL.as_bytes()), None);

    // Round-trips correctly when read back as bridge text.
    assert_eq!(
        read_as_bridge_text::<JqSemantics>(INFINITY_SENTINEL),
        OwnedValue::Float(f64::INFINITY)
    );
    assert_eq!(
        read_as_bridge_text::<JqSemantics>(NEG_INFINITY_SENTINEL),
        OwnedValue::Float(f64::NEG_INFINITY)
    );

    // A genuine document literal spelled coincidentally like the *old*
    // (pre-#1083/#1087) sentinel no longer collides with anything --
    // it round-trips as an ordinary overflow literal now.
    assert_eq!(
        OwnedValue::from_number_bytes::<JqSemantics>(b"1e999"),
        OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "1e999".into())
    );
}

/// #939: an infinite `NumberLiteral` backed by real document text (any
/// magnitude-overflow literal, e.g. `123e400`) is already guaranteed to
/// reparse to this exact value - reusing it avoids the disconnected
/// `1e999`/`-1e999` sentinel leaking into a downstream preview (#930's
/// `format_overflow_literal_mantissa` can then reformat the *real* text
/// instead of the sentinel's).
#[test]
fn test_to_json_for_reindex_reuses_overflow_literal_text() {
    let lit = OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), "123e400".into());
    assert_eq!(lit.to_json_for_reindex::<JqSemantics>().unwrap(), "123e400");

    let lit = OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-1e400".into());
    assert_eq!(lit.to_json_for_reindex::<JqSemantics>().unwrap(), "-1e400");
}

/// The internal bridge must not replace a long overflow literal with a
/// different spelling before the next filter sees it (#3025).
#[test]
fn test_to_json_for_reindex_keeps_long_overflow_literal() {
    let huge_literal = format!("{}e400", "9".repeat(300));
    let lit = OwnedValue::NumberLiteral(
        NumberRepr::Float(f64::INFINITY),
        huge_literal.clone().into(),
    );
    assert_eq!(
        lit.to_json_for_reindex::<JqSemantics>().unwrap(),
        huge_literal
    );
    assert_eq!(
        lit.to_json_for_reindex::<YqSemantics>().unwrap(),
        huge_literal
    );
}

/// Preserve finite source text even at #1211's pathological length.
#[test]
fn test_to_json_for_reindex_keeps_long_finite_literal() {
    let huge_zero_literal = format!("0.{}e-400", "0".repeat(200_000));
    let lit = OwnedValue::NumberLiteral(NumberRepr::Float(0.0), huge_zero_literal.clone().into());
    assert_eq!(
        lit.to_json_for_reindex::<JqSemantics>().unwrap(),
        huge_zero_literal
    );
    assert_eq!(
        lit.to_json_for_reindex::<YqSemantics>().unwrap(),
        huge_zero_literal
    );
}

#[test]
fn test_number_literal_number_str_matches_to_json() {
    let lit = OwnedValue::from_number_literal::<JqSemantics>("1e100");
    assert_eq!(lit.number_str().as_deref(), Some("1E+100"));
    assert_eq!(OwnedValue::Null.number_str(), None);

    // Plain Int/Float variants (not just NumberLiteral) also produce a
    // number_str, via Display rather than format_number_jq_compat.
    assert_eq!(OwnedValue::Int(7).number_str().as_deref(), Some("7"));
    assert_eq!(OwnedValue::Float(2.5).number_str().as_deref(), Some("2.5"));
}

/// #7468: a negative zero spelled with extra zeros keeps its sign in the text, as every
/// other spelled integer keeps its value (`-007` is `-7`).
#[test]
fn number_str_keeps_the_sign_of_a_spelled_negative_zero_7468() {
    for (literal, text) in [
        ("-0", "-0"),
        ("-00", "-0"),
        ("-0000", "-0"),
        ("-007", "-7"),
        ("00", "0"),
        ("+00", "0"),
    ] {
        let value = OwnedValue::from_number_literal::<JqSemantics>(literal);
        assert_eq!(value.number_str().as_deref(), Some(text), "{literal}");
    }
}

#[test]
fn test_from_number_literal_boxed_falls_back_to_null_for_unparseable_text() {
    // Callers gate on `is_valid_number` before reaching this (#966), but
    // it's defensive: neither an i64 nor f64 parse succeeding falls back
    // to `Null` (matching every other decode-failure path in this
    // codebase) rather than panicking or silently producing `0`.
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("not-a-number"),
        OwnedValue::Null
    );
}

#[test]
fn test_into_plain_number_drops_the_literal() {
    // Once a value is treated as a fresh computed number (what every
    // arithmetic operator does before matching), the literal is gone and
    // formatting falls back to plain Int/Float Display -- matching jq,
    // where only untouched values keep their original spelling.
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("1e100").into_plain_number(),
        OwnedValue::Float(1e100)
    );
    assert_eq!(
        OwnedValue::from_number_literal::<JqSemantics>("42").into_plain_number(),
        OwnedValue::Int(42)
    );
    // No-op for every other variant.
    assert_eq!(
        OwnedValue::Bool(true).into_plain_number(),
        OwnedValue::Bool(true)
    );
    assert_eq!(
        OwnedValue::String("x".into()).into_plain_number(),
        OwnedValue::String("x".into())
    );
}

#[test]
fn test_format_number_jq_compat_matches_jq_1_7_1() {
    // Pinned against jq-1.7.1 -- the exact cases from #387's repro.
    assert_eq!(format_number_jq_compat(b"1e100"), "1E+100");
    assert_eq!(format_number_jq_compat(b"1.0"), "1.0");
    assert_eq!(format_number_jq_compat(b"-0.0"), "-0.0");
    assert_eq!(format_number_jq_compat(b"1e-7"), "1E-7");
    assert_eq!(format_number_jq_compat(b"42"), "42");
    // e0/e-0 drop the exponent entirely.
    assert_eq!(format_number_jq_compat(b"5.5e0"), "5.5");
    // Negative exponents within [-5, -1] expand to decimal.
    assert_eq!(format_number_jq_compat(b"1e-3"), "0.001");
}

/// #1224: only reachable via a directly-constructed `NumberLiteral`
/// (see the function's own doc comment) -- `is_valid_number`'s gate
/// never lets this spelling through document/query input, so there's
/// no CLI repro, only this unit-level one. Oracle-verified via jq's
/// own lenient reader (`echo 007 | jq .` -> `7`, `echo +007 | jq .` ->
/// `7`, `echo 007.5 | jq .` -> `7.5`, `echo -007 | jq .` -> `-7`,
/// `echo -000 | jq .` -> `-0`) -- confirms the *target* canonical
/// spelling, not just that the old verbatim-echo was wrong.
#[test]
fn test_format_number_jq_compat_plain_integer_strips_leading_zero_and_plus() {
    assert_eq!(format_number_jq_compat(b"007"), "7");
    assert_eq!(format_number_jq_compat(b"+007"), "7");
    assert_eq!(format_number_jq_compat(b"+7"), "7");
    assert_eq!(format_number_jq_compat(b"-007"), "-7");
    // All-zero digits collapse to a single canonical "0" -- but the
    // sign survives even then (real jq's own negative-zero rule).
    assert_eq!(format_number_jq_compat(b"000"), "0");
    assert_eq!(format_number_jq_compat(b"-000"), "-0");
    // Already-canonical spellings are unaffected.
    assert_eq!(format_number_jq_compat(b"0"), "0");
    assert_eq!(format_number_jq_compat(b"-0"), "-0");
    assert_eq!(format_number_jq_compat(b"7"), "7");
}

/// Same rule, plain-decimal branch -- only the integer part loses a
/// digit; trailing zeros in the fractional part are untouched.
/// Oracle-verified (`echo -007.500 | jq .` -> `-7.500`).
#[test]
fn test_format_number_jq_compat_plain_decimal_strips_leading_zero_and_plus() {
    assert_eq!(format_number_jq_compat(b"007.5"), "7.5");
    assert_eq!(format_number_jq_compat(b"+1.5"), "1.5");
    assert_eq!(format_number_jq_compat(b"-007.500"), "-7.500");
    assert_eq!(format_number_jq_compat(b"000.000"), "0.000");
    assert_eq!(format_number_jq_compat(b"-000.0"), "-0.0");
    // Already-canonical spellings, including #1171's own leading-dot
    // case, are unaffected -- the same helper now covers both.
    assert_eq!(format_number_jq_compat(b"0.10"), "0.10");
    assert_eq!(format_number_jq_compat(b".500"), "0.500");
    assert_eq!(format_number_jq_compat(b"-.500"), "-0.500");
}

#[test]
fn test_format_number_jq_compat_invalid_utf8_falls_back_to_lossy() {
    // Not a real document number (the parser only ever hands this valid
    // UTF-8), but the function is `pub` and takes raw bytes, so it must
    // not panic on garbage.
    let raw = &[0xFF, 0xFE][..];
    assert_eq!(
        format_number_jq_compat(raw),
        String::from_utf8_lossy(raw).into_owned()
    );
}

#[test]
fn test_format_number_jq_compat_unparseable_exponent_falls_back_to_raw() {
    // "1e" contains 'e' but has no exponent digits, so it fails the f64
    // parse and falls back to echoing the input unchanged.
    assert_eq!(format_number_jq_compat(b"1e"), "1e");
}

#[test]
fn test_format_number_jq_compat_e0_integer_drops_exponent() {
    // e0 eliminates the exponent; when the result is a whole number it
    // takes the integer-formatting branch rather than float Display.
    assert_eq!(format_number_jq_compat(b"5e0"), "5");
    // #1207 review: this branch's own `is_sign_negative()` arm is only
    // reachable via a genuinely negative *nonzero* integer literal now
    // that `value == 0.0` (including `-0.0`) is intercepted earlier by
    // `format_near_zero_literal` -- no existing test exercised that arm
    // through its real case rather than incidentally through `-0e0`.
    assert_eq!(format_number_jq_compat(b"-5e0"), "-5");
}

/// #1264: an `exp == 0` literal outside the small-integer fast path
/// above (a fractional mantissa, or an integer whose magnitude is `>=
/// 1e15`) used to fall back to `format!("{value}")` -- plain `f64`
/// `Display` -- silently losing precision beyond `f64`'s own
/// round-trip guarantee instead of preserving the literal's exact
/// source digits the way every other case in this function does.
/// Oracle-verified against jq 1.7.1.
#[test]
fn test_format_number_jq_compat_e0_fractional_and_large_integer_preserve_precision_1264() {
    // Fractional mantissa: a trailing zero used to get silently dropped
    // (f64 Display trims it).
    assert_eq!(format_number_jq_compat(b"-807.77317590e0"), "-807.77317590");
    // Fractional mantissa past f64's ~17-significant-digit round-trip
    // guarantee: used to round to the nearest representable f64 instead
    // of echoing the literal's own digits.
    assert_eq!(
        format_number_jq_compat(b"-824118596092576.85097746e0"),
        "-824118596092576.85097746"
    );
    // Integer magnitude >= 1e15 (the small-integer fast path's own
    // cutoff): used to fall to the same lossy f64 Display, rounding to
    // the nearest representable value instead of the literal's exact
    // digits.
    assert_eq!(
        format_number_jq_compat(b"99999999999999999e0"),
        "99999999999999999"
    );
    assert_eq!(
        format_number_jq_compat(b"12345678901234567e0"),
        "12345678901234567"
    );
    // `e-0`/`E0`/`E-0` spellings all parse to the identical `exp == 0`,
    // exercised through the same removed fast path.
    assert_eq!(format_number_jq_compat(b"999.99e-0"), "999.99");
    assert_eq!(format_number_jq_compat(b"1.5E0"), "1.5");
}

/// #1008 code review: this was pinned to `"0"`, but real jq keeps the
/// exponent for a zero mantissa (verified against the pinned oracle:
/// `echo '{"a": 0e10}' | jq '.a'` -> `0E+10`) -- the old assertion
/// matched a bug (the scientific-notation branch's `value == 0.0` early
/// return dropped both sign and exponent for any zero-mantissa literal,
/// found while fixing that same branch's separate `-0.0` sign loss).
#[test]
fn test_format_number_jq_compat_zero_with_positive_exponent() {
    assert_eq!(format_number_jq_compat(b"0e10"), "0E+10");
}

#[test]
fn test_format_number_jq_compat_non_integer_mantissa() {
    // Docstring example: `12e2` -> `1.2E+3`. Exercises the mantissa's
    // shortest-round-tripping-precision loop (the integer fast path
    // covers only whole-number mantissas like `1`).
    assert_eq!(format_number_jq_compat(b"12e2"), "1.2E+3");
}

/// #1226: this test previously asserted `"1"`/`"-1"`, pinning the old
/// value-based `format_decimal_jq`'s output -- but real jq actually
/// keeps the mantissa's own trailing zeros here (`100e-2` -> `1.00`,
/// oracle-verified), since `100e-2` and `1e0` parse to the identical
/// `f64` and only the literal's own text distinguishes them. The old
/// assertion was itself wrong, not just superseded.
#[test]
fn test_format_number_jq_compat_negative_exponent_preserves_mantissa_trailing_zeros_1226() {
    assert_eq!(format_number_jq_compat(b"100e-2"), "1.00");
    assert_eq!(format_number_jq_compat(b"-100e-2"), "-1.00");
}

/// #930: a literal whose magnitude overflows f64 (e.g. `1e400`) used to
/// route into the finite path's `log10`/`pow` renormalization, producing
/// garbage (`"NaNE+2147483647"`) since that path needs a finite value to
/// renormalize. Every case here is oracle-verified against real jq
/// 1.7.1's `describe()`-equivalent value preview (`try (. + "s") catch
/// .` on the given literal as JSON input, which reaches the value
/// through `keys`/`.[]`-style operations that don't lose `NumberLiteral`
/// status the way arithmetic does).
#[test]
fn test_format_number_jq_compat_overflow_literal_matches_jq_1_7_1() {
    assert_eq!(format_number_jq_compat(b"1e400"), "1E+400");
    assert_eq!(format_number_jq_compat(b"-1e400"), "-1E+400");
    assert_eq!(format_number_jq_compat(b"123e400"), "1.23E+402");
    assert_eq!(format_number_jq_compat(b"12.34e400"), "1.234E+401");
    assert_eq!(format_number_jq_compat(b"0.5e400"), "5E+399");
    assert_eq!(format_number_jq_compat(b"100e400"), "1.00E+402");
    assert_eq!(format_number_jq_compat(b"9.999e400"), "9.999E+400");
    assert_eq!(format_number_jq_compat(b"1E400"), "1E+400");
}

/// #930 review: a leading-dot mantissa (`.5e400`, no digit before the
/// decimal point) has an *empty* integer part, which `int_part == "0"`
/// alone doesn't catch - the first version of this fix took the
/// `else` (mantissa >= 1) branch instead and panicked slicing
/// `&int_part[..1]` on an empty string. Oracle-verified: real jq treats
/// this identically to an explicit `0.5e400`.
#[test]
fn test_format_number_jq_compat_overflow_leading_dot_mantissa() {
    assert_eq!(format_number_jq_compat(b".5e400"), "5E+399");
    assert_eq!(format_number_jq_compat(b"-.5e400"), "-5E+399");
}

/// #930 review: jq's own literal-preservation only holds up to an
/// exponent magnitude just under 1,000,000,000 (decNumber's limit) -
/// beyond that, real jq falls back to `DBL_MAX` text, same as a
/// *computed* infinity (`infinite`). The first version of this fix had
/// no such ceiling, and separately parsed the exponent digits as `i32`
/// with a silent `unwrap_or(0)` fallback - so an exponent that
/// overflowed even that narrower range produced a flatly wrong `"1E+0"`
/// instead of anything resembling the real magnitude.
#[test]
fn test_format_number_jq_compat_overflow_exponent_ceiling_matches_jq_1_7_1() {
    // Just at the boundary: still literal-preserving text.
    assert_eq!(format_number_jq_compat(b"1e999999999"), "1E+999999999");
    assert_eq!(format_number_jq_compat(b"9e999999999"), "9E+999999999");
    // One past the boundary: DBL_MAX text instead.
    assert_eq!(
        format_number_jq_compat(b"1e1000000000"),
        "1.7976931348623157e+308"
    );
    assert_eq!(
        format_number_jq_compat(b"-1e1000000000"),
        "-1.7976931348623157e+308"
    );
    // An exponent digit string past i64's own range: still DBL_MAX
    // text, not a garbage or silently-wrong value.
    assert_eq!(
        format_number_jq_compat(b"1e99999999999999999999"),
        "1.7976931348623157e+308"
    );
}

/// #930 review: the exponent-parsing fallback used to reuse
/// `format_number_jq_compat`'s own `i32`-typed `exp`, which silently
/// zeroed via `unwrap_or(0)` for any exponent digit string past
/// `i32::MAX` (~10 digits) - producing `"1E+0"` for a value that's
/// actually astronomically large, well before the real ceiling above
/// even comes into play. `format_overflow_literal_mantissa` now
/// re-parses the exponent text itself at wide (`i128` as of #1270,
/// originally `i64`) precision instead.
#[test]
fn test_format_number_jq_compat_overflow_exponent_past_i32_matches_jq_1_7_1() {
    assert_eq!(
        format_number_jq_compat(b"1e2147483648"),
        "1.7976931348623157e+308"
    );
}

/// #930: a no-exponent overflow literal (e.g. a 400-digit plain integer)
/// takes the function's pre-existing "no exponent -> output as-is" early
/// return (before `value.parse()` is ever consulted), so it was already
/// correct - jq itself doesn't reformat these into scientific notation
/// either, it just echoes the digits (oracle-verified).
#[test]
fn test_format_number_jq_compat_overflow_no_exponent_is_unaffected() {
    let digits = "9".repeat(400);
    assert_eq!(format_number_jq_compat(digits.as_bytes()), digits);
}

/// #1099: the symmetric *underflow* case (a literal whose magnitude
/// underflows `f64` to exactly `0.0`, e.g. `1e-400`) used to lose the
/// mantissa entirely (`0E-400` instead of `1E-400`) -- `value == 0.0`
/// can't tell a genuinely-zero-mantissa literal apart from a nonzero
/// one that simply underflowed. In-process counterpart to
/// `jq_cli_tests.rs`'s CLI-level coverage of the same cases: those
/// spawn a subprocess and so are invisible to `cargo llvm-cov`, which
/// only instruments the test binary itself.
#[test]
fn test_format_number_jq_compat_underflow_preserves_mantissa_1099() {
    assert_eq!(format_number_jq_compat(b"1e-400"), "1E-400");
    assert_eq!(format_number_jq_compat(b"-1e-400"), "-1E-400");
    assert_eq!(format_number_jq_compat(b"12.34e-400"), "1.234E-399");
    assert_eq!(format_number_jq_compat(b"0.5e-400"), "5E-401");
    assert_eq!(format_number_jq_compat(b"100.5e-400"), "1.005E-398");
}

/// #1178: a genuinely-all-zero mantissa still shifts its printed
/// exponent by the fractional-zero-digit count, the same normalization
/// #1099's nonzero-mantissa case above already gets -- #1099's own
/// `test_format_number_jq_compat_underflow_beyond_i32_exponent_range_1099`
/// zero-mantissa case (`0e-2147483649`) only covers a no-fraction
/// spelling (shift 0), which is why this gap wasn't caught there.
/// In-process counterpart to `jq_cli_tests.rs`'s CLI-level `_1178`
/// tests, for the same `cargo llvm-cov` visibility reason as #1099's
/// own in-process test above.
#[test]
fn test_format_number_jq_compat_zero_mantissa_shifts_by_fraction_length_1178() {
    assert_eq!(format_number_jq_compat(b"0.000e-400"), "0E-403");
    assert_eq!(format_number_jq_compat(b"0.0e400"), "0E+399");
    assert_eq!(format_number_jq_compat(b"0.00e-400"), "0E-402");
    assert_eq!(format_number_jq_compat(b"-0.00e-400"), "-0E-402");
    // No-fraction spelling still has shift 0 -- unaffected regression
    // guard alongside #1099's existing one.
    assert_eq!(format_number_jq_compat(b"0e-400"), "0E-400");
}

/// #1099 code review: the exponent digit string was parsed at `i32`
/// width for `format_number_jq_compat`'s own notation dispatch (at the
/// time, an `exp == 0` / `(-5..0)` fast path, since removed by #1264 --
/// today's equivalent is `parse_literal_exponent`'s use inside
/// `normalize_extreme_literal_mantissa`'s shift math), and an
/// out-of-`i32`-range exponent silently became `0` via `.unwrap_or(0)`
/// -- misrouting into whichever "written exponent is exactly zero" path
/// existed at the time, before the mantissa-preserving logic above ever
/// ran. Widening that parse to `i64` (`parse_literal_exponent`) fixes it
/// for any realistic exponent, a fix this test still guards regardless
/// of which branch structure carries it.
#[test]
fn test_format_number_jq_compat_underflow_beyond_i32_exponent_range_1099() {
    // One exponent digit past i32::MIN (-2147483648) -- used to
    // silently dispatch through `exp == 0` and print bare `0`, losing
    // sign, mantissa, and exponent entirely.
    // Past decNumber's floor jq prints zero at the floor (#5508), keeping
    // the sign: what this guards is that the literal does not collapse
    // to the bare `0` the i32 `unwrap_or(0)` used to produce.
    assert_eq!(format_number_jq_compat(b"1e-2147483649"), "0E-1147483646");
    assert_eq!(format_number_jq_compat(b"-1e-2147483649"), "-0E-1147483646");
    // Right at the old i32 boundary -- must stay correct too, not just
    // the one-past case.
    assert_eq!(format_number_jq_compat(b"1e-2147483648"), "0E-1147483646");
    // Same bug, zero-mantissa side: a genuinely-zero mantissa at an
    // out-of-i32-range exponent also mis-dispatched through `exp == 0`.
    assert_eq!(format_number_jq_compat(b"0e-2147483649"), "0E-1147483646");
}

/// #1099: an exponent digit string beyond `i64`'s own range (but still
/// within `i128`'s, ~38 digits) is parsed exactly, not through the old
/// `i64`-width `parse_literal_exponent` (#1270 widened it to `i128`). It
/// is far below decNumber's floor, so jq prints zero there (#5508,
/// captured from jq 1.7.1).
#[test]
fn test_format_number_jq_compat_underflow_exponent_beyond_i64_range_1099() {
    assert_eq!(
        format_number_jq_compat(b"1e-99999999999999999999"),
        "0E-1147483646"
    );
}

/// #1270/#1273: `parse_literal_exponent`'s own saturating fallback -- an
/// exponent digit string that overflows even `i128` saturates internally
/// rather than erroring. #1273 stopped `format_near_zero_literal`
/// displaying the fixed sentinel as the literal's exponent; since #5508
/// every such underflow lands on decNumber's floor like any other, which
/// is also what jq 1.7.1 prints (captured), so the 45 nines and the
/// mantissa's shape no longer reach the output.
#[test]
fn test_format_number_jq_compat_underflow_exponent_beyond_i128_range_1270() {
    let huge_exponent = "9".repeat(45); // comfortably past i128::MIN's ~38 digits
    assert_eq!(
        format_number_jq_compat(format!("1e-{huge_exponent}").as_bytes()),
        "0E-1147483646"
    );
}

/// #1273: the all-zero-mantissa sibling of the test above --
/// `normalize_extreme_literal_mantissa`'s `Err(frac_len)` arm has its
/// own direct `parse_literal_exponent` call, a separate saturation site
/// from the `Ok` arm the test above exercises. Both clamp to the floor.
#[test]
fn test_format_number_jq_compat_all_zero_mantissa_exponent_beyond_i128_range_1273() {
    let huge_exponent = "9".repeat(45);
    assert_eq!(
        format_number_jq_compat(format!("0.0e-{huge_exponent}").as_bytes()),
        "0E-1147483646"
    );
}

/// #1273: a multi-digit mantissa under a saturated exponent. Its shift
/// is real (`123` shifts by 2) but cannot matter: the exponent is past
/// the floor by any shift, so every digit is dropped (jq 1.7.1 prints
/// `0E-1147483646` for it too).
#[test]
fn test_format_number_jq_compat_multidigit_mantissa_exponent_beyond_i128_range_1273() {
    let huge_exponent = "9".repeat(45);
    assert_eq!(
        format_number_jq_compat(format!("123e-{huge_exponent}").as_bytes()),
        "0E-1147483646"
    );
}

/// #1273 review round 2: folding the mantissa's `shift` into an exponent
/// that parsed exactly can itself leave `i128` (`0.005e<i128::MIN+1>`
/// shifts by -2). The fold saturates and the result is the floor, as for
/// any exponent that far down (captured from jq 1.7.1).
#[test]
fn test_format_number_jq_compat_shift_fold_saturates_even_when_parse_does_not_1273() {
    // exponent text = i128::MIN + 1 -- parses exactly on its own.
    let near_min = (i128::MIN + 1).to_string();
    assert_eq!(
        format_number_jq_compat(format!("0.005e{near_min}").as_bytes()),
        "0E-1147483646"
    );
}

/// #1273 review round 2, `Err(frac_len)` sibling of the test above: the
/// all-zero-mantissa arm's own `frac_len` subtraction can underflow
/// `i128` too, and lands on the floor the same way.
#[test]
fn test_format_number_jq_compat_frac_len_sub_saturates_even_when_parse_does_not_1273() {
    let near_min = (i128::MIN + 1).to_string();
    assert_eq!(
        format_number_jq_compat(format!("0.00e{near_min}").as_bytes()),
        "0E-1147483646"
    );
}

/// #1273 review round 2: a zero-padded overlong exponent must not leak
/// its padding. It used to be echoed verbatim; both signs now clamp
/// (`1e-000..` to the floor, `0.0e000..` to `Emax`, as in jq 1.7.1).
#[test]
fn test_format_number_jq_compat_raw_exponent_echo_strips_leading_zeros_1273() {
    let huge_exponent = "9".repeat(45);
    assert_eq!(
        format_number_jq_compat(format!("1e-00000{huge_exponent}").as_bytes()),
        "0E-1147483646"
    );
    assert_eq!(
        format_number_jq_compat(format!("0.0e000{huge_exponent}").as_bytes()),
        "0E+999999999"
    );
}

/// #5508: the extreme-exponent rows of the issue, each captured from
/// jq 1.7.1 (`echo <literal> | jq -c .`). A zero's exponent is clamped
/// to `Emax` above and decNumber's floor below; a nonzero coefficient is
/// rounded half-up on the first digit dropped at the floor, which can
/// carry and lengthen it.
#[test]
fn test_format_number_jq_compat_extreme_exponent_clamp_and_floor_rounding_5508() {
    for (literal, expected) in [
        // A zero's exponent is raised or lowered to the bounds.
        ("0e999999999", "0E+999999999"),
        ("0e1000000000", "0E+999999999"),
        ("0e9999999999", "0E+999999999"),
        ("-0e9999999999", "-0E+999999999"),
        ("0.0e9999999999", "0E+999999999"),
        ("0.0e999999999", "0E+999999998"),
        // The fraction's shift is applied before the clamp, not after.
        ("0.0e1000000001", "0E+999999999"),
        ("0.00e1000000002", "0E+999999999"),
        ("0e-1147483646", "0E-1147483646"),
        ("0e-1147483647", "0E-1147483646"),
        ("0e-9999999999", "0E-1147483646"),
        ("0.0e-1147483645", "0E-1147483646"),
        ("0.00e-1147483646", "0E-1147483646"),
        // A coefficient at or above the floor keeps every digit.
        ("1e-1000000000", "1E-1000000000"),
        ("1e-1147483646", "1E-1147483646"),
        ("12.5e-1147483645", "1.25E-1147483644"),
        // Below it the first dropped digit rounds half-up.
        ("1e-1147483647", "0E-1147483646"),
        ("4.99999e-1147483647", "0E-1147483646"),
        ("5e-1147483647", "1E-1147483646"),
        ("-5e-1147483647", "-1E-1147483646"),
        ("0.5e-1147483646", "1E-1147483646"),
        ("0.5e-1147483647", "0E-1147483646"),
        ("94e-1147483648", "1E-1147483646"),
        ("12.5e-1146483646", "1.25E-1146483645"),
        ("12.5e-1147483646", "1.3E-1147483645"),
        ("-12.5e-1147483646", "-1.3E-1147483645"),
        ("1.50e-1147483646", "2E-1147483646"),
        ("123456789e-1147483650", "1.2346E-1147483642"),
        ("123456789e-1147483654", "1E-1147483646"),
        ("1234567895e-1147483656", "0E-1147483646"),
        // A carry lengthens the coefficient.
        ("99.5e-1147483647", "1.0E-1147483645"),
        ("9.95e-1147483645", "1.00E-1147483644"),
        ("99.95e-1147483645", "1.000E-1147483643"),
        // The issue's own table.
        ("0e999999999999999999999999", "0E+999999999"),
        ("0e1000000000", "0E+999999999"),
        ("1e-9999999999", "0E-1147483646"),
        ("1.5e-9999999999", "0E-1147483646"),
        ("0e-9999999999", "0E-1147483646"),
    ] {
        assert_eq!(
            format_number_jq_compat(literal.as_bytes()),
            expected,
            "{literal}"
        );
    }
}

/// `parse_literal_exponent`'s positive-sign saturation arm
/// (`i128::MAX`), the counterpart to the `i128::MIN` case pinned above
/// -- reached via `format_overflow_literal_mantissa` (a written
/// exponent with no `-`, so `f64` parsing overflows to `+infinity`
/// long before the exponent digit string itself overflows `i128`).
/// `new_exp` saturating to `i128::MAX` is still far past the
/// `1_000_000_000` overflow ceiling, so this correctly falls to the
/// same DBL_MAX preview text as any other overflowed literal --
/// oracle-verified against jq 1.7.1.
#[test]
fn test_format_number_jq_compat_overflow_exponent_beyond_i128_range_1270() {
    let huge_exponent = "9".repeat(45);
    assert_eq!(
        format_number_jq_compat(format!("1e{huge_exponent}").as_bytes()),
        "1.7976931348623157e+308"
    );
}

/// #1270's own repro, now at the floor (#5508): a 24-digit exponent is
/// an `i128` it folds the mantissa's shift into exactly, and the result
/// is far below decNumber's `Etiny`, so every digit is dropped and jq
/// 1.7.1 prints the floor for each of these shapes (captured).
#[test]
fn test_format_number_jq_compat_astronomically_negative_exponent_preserves_digits_1270() {
    let exp24 = "9".repeat(24);
    for literal in [
        format!("1e-{exp24}"),
        format!("12.5e-{exp24}"),
        // All-zero mantissa (the `Err(frac_len)` branch).
        format!("0.0e-{exp24}"),
    ] {
        assert_eq!(
            format_number_jq_compat(literal.as_bytes()),
            "0E-1147483646",
            "{literal}"
        );
    }
}

/// #1177: a literal that parses to a nonzero but *subnormal* `f64`
/// (below `f64::MIN_POSITIVE`, but still representable) used to render
/// its mantissa as the literal text `"inf"` -- not valid JSON.
/// `libm::pow(10.0, log10(abs_value).floor())` itself underflows to
/// `0.0` at the extreme low end of the subnormal range, making
/// `abs_value / 0.0 = +inf`. Verified live against jq 1.7.1.
#[test]
fn test_format_number_jq_compat_subnormal_preserves_mantissa_1177() {
    assert_eq!(format_number_jq_compat(b"5e-324"), "5E-324");
    assert_eq!(format_number_jq_compat(b"-5e-324"), "-5E-324");
    assert_eq!(format_number_jq_compat(b"1e-323"), "1E-323");
    assert_eq!(format_number_jq_compat(b"4.9e-324"), "4.9E-324");
    assert_eq!(format_number_jq_compat(b"9.9e-324"), "9.9E-324");
    assert_eq!(format_number_jq_compat(b"2.5e-320"), "2.5E-320");
    assert_eq!(format_number_jq_compat(b"1e-315"), "1E-315");
    assert_eq!(format_number_jq_compat(b"1e-310"), "1E-310");
}

/// #1177 review self-check: a normal (non-subnormal) tiny value right
/// at and just above the `f64::MIN_POSITIVE` boundary (2.2250738585072014e-308)
/// must still take the finite `log10`/`pow` path unchanged -- the new
/// subnormal check uses `<`, not `<=`, so it doesn't over-broaden into
/// values the existing path already handles correctly. All three
/// literals here are individually confirmed `f64::is_normal() == true`
/// (an earlier draft of this test used `1.5e-308`, which is actually
/// *subnormal* -- `1.5 < 2.2250738585072014` -- and so silently tested
/// the new code path instead of the old one it claimed to guard,
/// caught in code review).
#[test]
fn test_format_number_jq_compat_normal_boundary_near_min_positive_unaffected_1177() {
    assert_eq!(format_number_jq_compat(b"2.3e-308"), "2.3E-308");
    assert_eq!(format_number_jq_compat(b"3e-308"), "3E-308");
    assert_eq!(format_number_jq_compat(b"1e-300"), "1E-300");
}

/// #930/#3257: an overflowed literal's mantissa can be arbitrarily long
/// (it's document-controlled text). This used to be truncated to
/// `MAX_RENDERED_MANTISSA_DIGITS` (100,000) before #3257 removed that
/// cap -- real jq has none (oracle-verified past 500,000 digits, no
/// ceiling found), so it renders every given digit here too. This
/// literal's own digit count (150,001) exceeds the old cap, and its
/// shifted exponent (150,399) still exceeds its own digit count, so it
/// stays on the scientific path (`format_positive_shifted_plain`,
/// #1244's own fix, correctly declines and falls through here -- see
/// `test_format_number_jq_compat_overflow_huge_mantissa_stays_plain_when_digits_cover_it_1244`
/// for the sibling case where the *same* overflow path picks plain
/// instead). Pins the full, untruncated mantissa text and the exponent
/// together, matching jq exactly rather than a bounded prefix.
#[test]
fn test_format_number_jq_compat_overflow_huge_mantissa_stays_full_past_the_old_cap_3257() {
    let mantissa = "9".repeat(150_000);
    let literal = format!("{mantissa}.5e400");
    let result = format_number_jq_compat(literal.as_bytes());
    let expected = format!("9.{}5E+150399", "9".repeat(149_999));
    assert_eq!(result, expected);
}

/// PR #3281 review: `format_number_jq_compat` (real output) is
/// unconditionally uncapped by design (the test above), but
/// `format_number_for_preview` -- the twin `stream_owned_value_json_jq`
/// uses, reached only from `dump_truncated`'s tiny (14-29 byte)
/// `PreviewSink` budget -- must stay cheap to *construct* regardless of
/// how large the source literal is, or an adversarial multi-megabyte
/// literal reaching an error message costs seconds just to build a
/// string almost none of which is ever kept. Asserts the *mechanism*
/// (`mantissa_str`'s own length is bounded) directly rather than via
/// wall-clock timing, so a future regression here fails deterministically
/// rather than only showing up as a slow CI run: confirmed live
/// before this fix, previewing an error on a 50,000,000-digit literal
/// took multiple seconds; after, well under the cap regardless of size.
#[test]
fn format_number_for_preview_bounds_mantissa_construction_cost_3281() {
    for digit_count in [1_000, 10_000_000] {
        let mantissa = "9".repeat(digit_count);
        let literal = format!("{mantissa}e400");
        let exp_pos = literal.find('e').unwrap();
        let result =
            normalize_extreme_literal_mantissa(&literal, exp_pos, Some(PREVIEW_MANTISSA_DIGIT_CAP))
                .expect("nonzero mantissa");
        assert!(
            result.mantissa_str.len() <= PREVIEW_MANTISSA_DIGIT_CAP + 2,
            "mantissa_str must stay capped regardless of input size \
                 (digit_count={digit_count}): got {} chars",
            result.mantissa_str.len() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is the failure message for the assertion this test exists to make (#3281)"
        );
        // `digit_count` itself must stay the *true* size -- the cap only
        // bounds what gets copied into `mantissa_str`, never the count
        // notation-choice decisions need (see this function's own doc
        // comment).
        assert_eq!(result.digit_count, digit_count as i128);
    }

    // End-to-end: the actual entry point the streaming preview path
    // calls, confirming the same bound holds through the full
    // format_number_jq_compat_at dispatch, not just the inner helper.
    let huge = "9".repeat(10_000_000);
    let literal = format!("{huge}e400");
    let preview = format_number_for_preview(literal.as_bytes());
    assert!(
        preview.len() < 100,
        "preview output must stay small regardless of input size: got {} chars",
        preview.len() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is the failure message for the assertion this test exists to make (#3281)"
    );
    assert!(preview.starts_with("9.999999999"), "got: {preview}");
}

/// #1180: an insignificant leading zero or `+` in the mantissa's integer
/// part used to be misread as its own significant leading digit,
/// splicing the decimal point in one position too early (`007e-400` ->
/// `0.07E-398` instead of `7E-400`) and leaking an un-normalized `+`
/// straight into the output (`+0e-400` -> `+.0E-399` instead of
/// `0E-400`). Only reachable by calling this `pub` function directly
/// with a non-canonical mantissa spelling -- succinctly's own JSON/YAML
/// literal-construction grammars already reject a leading zero or `+`
/// before ever building a `NumberLiteral`, so no CLI input reaches this
/// path with either spelling today.
#[test]
fn test_format_number_jq_compat_leading_zero_or_plus_mantissa_1180() {
    // Leading zero, both underflow and overflow directions.
    assert_eq!(format_number_jq_compat(b"007e-400"), "7E-400");
    assert_eq!(format_number_jq_compat(b"007e400"), "7E+400");
    // A leading zero ahead of more than one significant digit still
    // shifts by the significant digits' own count, not the raw
    // int-part length.
    assert_eq!(format_number_jq_compat(b"0070e-400"), "7.0E-399");
    // Leading zero(s) with no significant digit at all: same as a bare
    // `0`, falls into the genuinely-all-zero-mantissa case (#1178).
    assert_eq!(format_number_jq_compat(b"000e-400"), "0E-400");
    // Leading `+`, both alone and ahead of a genuine digit.
    assert_eq!(format_number_jq_compat(b"+0e-400"), "0E-400");
    assert_eq!(format_number_jq_compat(b"+1e400"), "1E+400");
}

/// #1180 review (Efficiency angle): stripping leading zeros is an O(k)
/// scan over the leading-zero run. A document-controlled mantissa with
/// a huge leading-zero run must still produce the correct, bounded
/// output rather than hanging or blowing up -- trivially bounded here
/// regardless of #3257's cap removal, since a leading-zero run trims
/// away to a single significant digit (`"9"`), unlike
/// `test_format_number_jq_compat_overflow_huge_mantissa_stays_full_past_the_old_cap_3257`
/// above, whose huge mantissa has no leading zeros to trim and so never
/// exercises this scan at all.
#[test]
fn test_format_number_jq_compat_huge_leading_zero_run_is_bounded_1180() {
    let mantissa = format!("{}9", "0".repeat(2_000_000));
    let literal = format!("{mantissa}e400");
    assert_eq!(format_number_jq_compat(literal.as_bytes()), "9E+400");
}

/// #1207: a genuinely-zero-mantissa literal (`value == 0.0`) picks
/// notation on its own *shifted* exponent (written exponent minus the
/// mantissa's fractional-zero-digit count, #1178's shift math), not the
/// literal's raw written exponent the way `format_number_jq_compat`'s
/// `exp == 0`/`(-5..0)` fast paths do for everything else -- before this
/// fix, every zero-mantissa literal with a nonzero written exponent went
/// straight to `format_near_zero_literal`'s unconditional scientific
/// output, regardless of how small the resulting exponent magnitude
/// actually was. Oracle-verified against jq 1.7.1 for the
/// full boundary, shifted exponents -8..=2 (`0e{shifted}` has no
/// fraction digits, so its shift is 0 and its shifted exponent equals
/// its written one).
#[test]
fn test_format_number_jq_compat_zero_mantissa_notation_threshold_1207() {
    // Deep in scientific territory on the underflow side, and the one
    // step just past the decimal window's own boundary.
    assert_eq!(format_number_jq_compat(b"0e-8"), "0E-8");
    assert_eq!(format_number_jq_compat(b"0e-7"), "0E-7");
    // The decimal-expansion window: shifted exponent -6..=-1, i.e.
    // 6 down to 1 zeros after the point.
    assert_eq!(format_number_jq_compat(b"0e-6"), "0.000000");
    assert_eq!(format_number_jq_compat(b"0e-5"), "0.00000");
    assert_eq!(format_number_jq_compat(b"0e-4"), "0.0000");
    assert_eq!(format_number_jq_compat(b"0e-3"), "0.000");
    assert_eq!(format_number_jq_compat(b"0e-2"), "0.00");
    assert_eq!(format_number_jq_compat(b"0e-1"), "0.0");
    // Shifted exponent exactly 0: bare integer, no decimal point at all.
    assert_eq!(format_number_jq_compat(b"0e0"), "0");
    // Positive shifted exponent: scientific again.
    assert_eq!(format_number_jq_compat(b"0e1"), "0E+1");
    assert_eq!(format_number_jq_compat(b"0e2"), "0E+2");
    // Sign is preserved through every branch (`-0.0` is `value == 0.0`
    // too, and `log10(0)` is undefined so jq keeps the written sign
    // rather than trying to derive one).
    assert_eq!(format_number_jq_compat(b"-0e-8"), "-0E-8");
    assert_eq!(format_number_jq_compat(b"-0e-1"), "-0.0");
    assert_eq!(format_number_jq_compat(b"-0e0"), "-0");
    assert_eq!(format_number_jq_compat(b"-0e1"), "-0E+1");
    // A written fractional zero digit shifts the exponent exactly like
    // #1178's already-scientific case does, so the same classification
    // above is reachable via a *different* written exponent than the
    // no-fraction cases -- e.g. `0.0e-5`'s shift is -6 (written -5,
    // minus 1 fractional digit), landing in the same decimal window as
    // `0e-6` above despite a different written exponent.
    assert_eq!(format_number_jq_compat(b"0.0e-5"), "0.000000"); // shift -6
    assert_eq!(format_number_jq_compat(b"0.0e0"), "0.0"); // shift -1
    assert_eq!(format_number_jq_compat(b"0.0e1"), "0"); // shift 0
    assert_eq!(format_number_jq_compat(b"0.00e-1"), "0.000"); // shift -3
    assert_eq!(format_number_jq_compat(b"0.0000e-1"), "0.00000"); // shift -5
                                                                  // A genuinely-underflowed *nonzero* mantissa (`value == 0.0` from
                                                                  // parsing, but the literal's own digits are not all zero) never
                                                                  // enters this small-window notation regardless of its own shifted
                                                                  // exponent's magnitude -- unaffected by #1207, still always
                                                                  // scientific, matching #1099/#1178's existing coverage.
    assert_eq!(format_number_jq_compat(b"1e-400"), "1E-400");
}

/// #1226: extends #1207's shifted-exponent notation rule from zero
/// mantissas to *nonzero* ones -- `format_number_jq_compat`'s `exp ==
/// 0`/`(-5..0)` fast paths used the literal's raw written exponent for
/// every nonzero mantissa too, so a mantissa with 2+ significant
/// digits (shifting the true magnitude away from what's written) could
/// land in the wrong notation. Oracle-verified against jq 1.7.1 for
/// every case below.
#[test]
fn test_format_number_jq_compat_nonzero_mantissa_notation_threshold_1226() {
    // The issue's own repro set: written exponent -6 sits just outside
    // the *old*, too-narrow `-5..0` window, but shift 0 (single-digit
    // mantissa) means shifted exponent is also -6 -- inside the real
    // `-6..=-1` window, so this must be decimal, not scientific.
    assert_eq!(format_number_jq_compat(b"5e-6"), "0.000005");
    // One step further out: shifted exponent -7, still scientific.
    assert_eq!(format_number_jq_compat(b"1e-7"), "1E-7");
    // A multi-digit mantissa shifts the exponent further still: `123`
    // is 3 digits, shift 2, so `123e-6`'s shifted exponent is -4.
    assert_eq!(format_number_jq_compat(b"123e-6"), "0.000123");
    assert_eq!(format_number_jq_compat(b"999e-6"), "0.000999");
    // Trailing zeros in the mantissa survive the decimal expansion --
    // `100e-7`'s shifted exponent is -5 (shift 2), and its own
    // trailing "00" must appear after the leading "1", not be lost the
    // way a value-only renderer (`0.00001` from the parsed f64 alone)
    // would lose them.
    assert_eq!(format_number_jq_compat(b"100e-7"), "0.0000100");
    // Already-correct cases before this fix (written exponent already
    // sat inside the old window and happened to agree with the
    // shifted one) stay correct.
    assert_eq!(format_number_jq_compat(b"123e-5"), "0.00123");
    assert_eq!(format_number_jq_compat(b"1e-3"), "0.001");

    // Shifted exponent exactly 0 -- a case the old `exp == 0` fast
    // path only caught when the *written* exponent was also 0. A
    // multi-digit mantissa can reach shifted exponent 0 via a
    // *nonzero* written exponent instead: `50e-1` (shift 1, written
    // -1) keeps its own trailing zero as `5.0`, not the bare `5` a
    // value-based renderer would give (`50e-1` and `5e0` parse to the
    // identical `f64`). `15e-1` (shift 1, written -1) similarly keeps
    // its own fractional digit as `1.5`. `0.5e1` (shift -1, written 1)
    // has no fractional remainder after normalizing, so it *does*
    // collapse to the bare integer `5`.
    assert_eq!(format_number_jq_compat(b"50e-1"), "5.0");
    assert_eq!(format_number_jq_compat(b"15e-1"), "1.5");
    assert_eq!(format_number_jq_compat(b"0.5e1"), "5");
    assert_eq!(format_number_jq_compat(b"5e-1"), "0.5");

    // Many-significant-digit mantissas at shifted exponent 0 stay
    // plain decimal regardless of digit count (unlike the *positive*
    // shifted-exponent side, tracked separately as #1244).
    assert_eq!(
        format_number_jq_compat(b"99999999999999e-13"),
        "9.9999999999999"
    );
    assert_eq!(
        format_number_jq_compat(b"12345678901234e-13"),
        "1.2345678901234"
    );

    // Sign is preserved through every branch.
    assert_eq!(format_number_jq_compat(b"-5e-6"), "-0.000005");
    assert_eq!(format_number_jq_compat(b"-50e-1"), "-5.0");
    assert_eq!(format_number_jq_compat(b"-0.5e1"), "-5");

    // Already-correct positive-exponent cases (untouched by #1226,
    // which only widens the negative-side window) stay correct.
    assert_eq!(format_number_jq_compat(b"5e0"), "5");
    assert_eq!(format_number_jq_compat(b"1e1"), "1E+1");
    assert_eq!(format_number_jq_compat(b"5e1"), "5E+1");

    // A genuinely-underflowed *nonzero* mantissa (`!value.is_normal()`,
    // #1099/#1177) never enters this notation window regardless of its
    // own shifted exponent's magnitude -- unaffected by #1226, routed
    // through `format_near_zero_literal`'s subnormal path instead,
    // still always scientific.
    assert_eq!(format_number_jq_compat(b"1e-400"), "1E-400");
}

/// #1206 bug 1: the scientific-notation path's mantissa rendering used
/// to re-derive the mantissa from the parsed `f64` via
/// `libm::log10`/`libm::pow`, then unconditionally trim trailing zeros
/// -- losing a source spelling's own trailing zeros the way #993
/// already established `NumberLiteral` rendering must not. Fixed by
/// reusing the `normalize_extreme_literal_mantissa`-derived,
/// source-digit-preserving mantissa/shifted-exponent pair every other
/// scientific-notation-producing path here already uses. Every case
/// below oracle-verified against jq 1.7.1.
#[test]
fn test_format_number_jq_compat_scientific_notation_preserves_trailing_zeros_1206() {
    assert_eq!(format_number_jq_compat(b"1.50e10"), "1.50E+10");
    assert_eq!(format_number_jq_compat(b"2.500e-20"), "2.500E-20");
    assert_eq!(format_number_jq_compat(b"1.20e6"), "1.20E+6");
    assert_eq!(format_number_jq_compat(b"3.000e100"), "3.000E+100");
    assert_eq!(format_number_jq_compat(b"5.0e-7"), "5.0E-7");
    assert_eq!(format_number_jq_compat(b"-5.0e-7"), "-5.0E-7");
}

/// #1206 bug 2: the same `f64`-arithmetic mantissa rendering's "snap to
/// nearest integer if very close" heuristic
/// (`(value.round() - value).abs() < 1e-10`) didn't re-validate the
/// snapped result was still `< 10`, so a mantissa arbitrarily close to
/// (but strictly less than) the next power of ten could round up to
/// exactly `10` -- violating scientific notation's own `[1, 10)`
/// single-leading-digit invariant and silently producing a
/// *numerically wrong* value/exponent pair, not just an imprecise
/// spelling. The string-based mantissa this now reuses has no such
/// snapping step at all, so the invariant can't be violated regardless
/// of how close the source digits sit to a power-of-ten boundary.
/// Oracle-verified against jq 1.7.1.
#[test]
fn test_format_number_jq_compat_scientific_notation_mantissa_stays_below_ten_1206() {
    assert_eq!(
        format_number_jq_compat(b"9.9999999999999e-64"),
        "9.9999999999999E-64"
    );
    assert_eq!(
        format_number_jq_compat(b"9.9999999999999e-307"),
        "9.9999999999999E-307"
    );
    assert_eq!(
        format_number_jq_compat(b"9.999999999999999e300"),
        "9.999999999999999E+300"
    );
    assert_eq!(
        format_number_jq_compat(b"-9.9999999999999e-64"),
        "-9.9999999999999E-64"
    );
}

/// #1244: a large positive-magnitude literal's plain-vs-scientific
/// notation choice depends on real jq's own significant-digit count
/// (`shifted_exp < digit_count`), not a simple exponent window the way
/// the negative side (#1226) does. Both of this issue's own
/// oracle-verified repros: `500000e-1` (shifted exponent `4`, but `6`
/// given digits -- stays plain) and `99999999999999e1` (shifted
/// exponent `14`, but only `14` given digits -- one short, goes
/// scientific).
#[test]
fn test_format_number_jq_compat_positive_shifted_exponent_digit_count_threshold_1244() {
    assert_eq!(format_number_jq_compat(b"500000e-1"), "50000.0");
    assert_eq!(
        format_number_jq_compat(b"99999999999999e1"),
        "9.9999999999999E+14"
    );
    // Negative-sign counterpart, same digit-count/shift relationship.
    assert_eq!(format_number_jq_compat(b"-500000e-1"), "-50000.0");
    // More given digits than the shift needs: extra digits land after
    // the decimal point, matching real jq's own `1200000000.00`.
    assert_eq!(format_number_jq_compat(b"120000000000e-2"), "1200000000.00");
    // A single given digit can never cover any positive shift -- always
    // scientific, regardless of how large the shift is.
    assert_eq!(format_number_jq_compat(b"1e10"), "1E+10");
    // Exactly enough digits to cover the shift with none left over: no
    // trailing decimal point. A nonzero written exponent, so this
    // actually reaches `format_positive_shifted_plain` (a written
    // exponent of `0` is intercepted earlier by this function's own
    // `exp == 0` fast path -- see #1264).
    assert_eq!(format_number_jq_compat(b"999.99e2"), "99999");
}

/// #1253: `format_number_jq_compat`'s scientific-notation mantissa used
/// to inherit `MAX_RENDERED_MANTISSA_DIGITS` (originally tuned for the
/// overflow/near-zero paths only) via #1206's shared string-based
/// rendering, silently truncating an *ordinary*, normal-magnitude
/// literal's mantissa at 32 significant digits even though its notation
/// choice (scientific, `shifted_exp >= digit_count`) was already
/// correct. Real jq preserves full literal precision unconditionally
/// (oracle-verified up to 100,000 significant digits) -- this pins the
/// issue's own 44-digit repro round-tripping exactly, well past the old
/// 32-digit cap.
#[test]
fn test_format_number_jq_compat_scientific_mantissa_precision_above_old_cap_1253() {
    assert_eq!(
        format_number_jq_compat(b"1.234567890123456789012345678901234567890123e50"),
        "1.234567890123456789012345678901234567890123E+50"
    );
}

/// #1253 review: `format_positive_shifted_plain`'s `shifted_exp <
/// digit_count` rule was originally wired into `format_number_jq_compat`
/// only, leaving `format_overflow_literal_mantissa` -- reached once the
/// literal's own magnitude already overflows `f64` -- unconditionally
/// scientific regardless of digit count. An overflowed *value* doesn't
/// mean the *literal* lacks enough given digits to stay plain: 400
/// given nines is itself an `f64` overflow (`9e399` alone already
/// exceeds `f64::MAX`), yet real jq still renders every one of those
/// 400 given digits plainly, since `shifted_exp` (399) is still less
/// than `digit_count` (400) -- oracle-verified against jq 1.7.1.
#[test]
fn test_format_number_jq_compat_overflow_huge_mantissa_stays_plain_when_digits_cover_it_1244() {
    let mantissa = "9".repeat(400);
    assert_eq!(
        format_number_jq_compat(format!("{mantissa}e0").as_bytes()),
        mantissa
    );
    // One digit short of covering the shift: falls back to scientific,
    // same as the non-overflow path's own boundary (#1244).
    assert_eq!(
        format_number_jq_compat(format!("{mantissa}e1").as_bytes()),
        format!("9.{}E+400", "9".repeat(399))
    );
}

/// #1274 fix: `format_overflow_literal_mantissa` used to flip a literal
/// with more than 100,001 significant digits from plain to (truncated)
/// scientific notation even when the literal's own given digits were
/// enough to cover the shift and stay plain -- `format_positive_shifted_plain`'s
/// decision used the true `digit_count`, but `mantissa_str` had already
/// been truncated to the render cap (removed entirely by #3257) before
/// that decision could see it. Fixed by deciding eligibility on the
/// cap-independent `new_exp`/`digit_count` first and only then fetching
/// an uncapped mantissa when eligible. Real jq stays plain at this
/// scale unconditionally (oracle-verified past 500,000 digits, no
/// ceiling found).
///
/// This test used to pin the pre-fix divergence at exactly the old
/// cap's boundary (`git log` has the characterization-test version); it
/// now pins the fix instead: both sides of that old boundary, plus a
/// scale well past it, stay plain and match real jq exactly.
#[test]
fn test_format_number_jq_compat_overflow_plain_stays_plain_past_the_render_cap_1274() {
    let at_cap = "9".repeat(100_001); // one past the old 100,000-digit cap
    assert_eq!(
        format_number_jq_compat(format!("{at_cap}e0").as_bytes()),
        at_cap,
        "at 100,001 given digits: stays plain"
    );

    let past_cap = "9".repeat(100_002); // two past the old cap
    assert_eq!(
        format_number_jq_compat(format!("{past_cap}e0").as_bytes()),
        past_cap,
        "at 100,002 given digits: previously flipped to truncated \
             scientific -- now stays plain, matching real jq"
    );

    // Well past the old cap (2x), to prove this is genuinely unbounded
    // now, not just a boundary shifted by one -- oracle-verified
    // against real jq up to 500,000 digits, no ceiling found.
    let well_past_cap = "3".repeat(200_000);
    assert_eq!(
        format_number_jq_compat(format!("{well_past_cap}e0").as_bytes()),
        well_past_cap
    );
}

/// #1274 review: the magnitude-`< 1` branch of
/// `normalize_extreme_literal_mantissa` (a leading-zero-fraction
/// mantissa, e.g. `0.999...e400`), reached via the same
/// `format_overflow_literal_mantissa` plain-eligibility path as the
/// magnitude-`>= 1` case `test_format_number_jq_compat_overflow_plain_stays_plain_past_the_render_cap_1274`
/// above already covers -- but a *different* code path inside
/// `normalize_extreme_literal_mantissa` (the `int_part.is_empty()` arm,
/// not the `else` arm), so it needed its own coverage: a full round-trip
/// test on only the `else` arm doesn't exercise this one at all.
#[test]
fn test_format_number_jq_compat_overflow_plain_stays_plain_past_the_render_cap_fraction_branch_1274(
) {
    // `0.` + 100,002 nines + `e400`: mantissa shift is `-1` (leading
    // nonzero fractional digit at position 0), so `new_exp = 400 - 1 =
    // 399`, still `< digit_count` (100,002) -- plain-eligible. Unlike
    // the magnitude->=1 sibling test above, `new_exp` doesn't land on
    // `digit_count - 1` here, so the correct output isn't a bare
    // integer -- it's the decimal point inserted 400 digits in
    // (oracle-verified against real jq 1.7.1).
    let digits = "9".repeat(100_002); // two past the old 100,000-digit cap
    let expected = format!("{}.{}", "9".repeat(400), "9".repeat(99_602));
    assert_eq!(
        format_number_jq_compat(format!("0.{digits}e400").as_bytes()),
        expected,
        "magnitude < 1, past the render cap: stays plain, matching real jq"
    );
}

/// #1274 review: `digit_count` -- not `shifted_exp` -- is what actually
/// needs to be large to trigger this bug class, so it's reachable even
/// through `format_number_jq_compat`'s
/// *ordinary* (non-overflow) path, for a perfectly ordinary-magnitude
/// value with an enormous fractional part -- previously undetected
/// because every other test in this area happened to pair a huge digit
/// count with a huge shift (the overflow path's own territory). Also
/// covers `format_shifted_mantissa`'s `shifted_exp == 0` window
/// directly (`shift = 0` here, both cases), which -- unlike
/// `format_positive_shifted_plain` -- has no scientific fallback to
/// silently mask a truncated mantissa behind at all: it must always
/// render every given digit.
#[test]
fn test_format_number_jq_compat_ordinary_path_plain_stays_plain_past_the_render_cap_1274() {
    let frac = "9".repeat(150_000);
    // shift = 0 (single leading digit `7`): exercises
    // `format_shifted_mantissa`'s `shifted_exp == 0` arm directly.
    assert_eq!(
        format_number_jq_compat(format!("7.{frac}e0").as_bytes()),
        format!("7.{frac}"),
        "ordinary (non-overflow) path, shifted_exp == 0, digit_count past the cap"
    );

    // A modest positive shift, still nowhere near overflowing `f64`,
    // routes through `format_positive_shifted_plain` instead --
    // exercising this bug class's other branch on the ordinary path.
    let int_part = "1".repeat(50);
    assert_eq!(
        format_number_jq_compat(format!("{int_part}.{frac}e0").as_bytes()),
        format!("{int_part}.{frac}"),
        "ordinary (non-overflow) path, positive shifted_exp, digit_count past the cap"
    );
}

/// `depth` levels of single-element array nesting: `[[[...[Null]...]]]`.
fn linear_array_nest(depth: usize) -> OwnedValue {
    let mut v = OwnedValue::Null;
    for _ in 0..depth {
        v = OwnedValue::array_from(vec![v]);
    }
    v
}

/// #1005: a value built at query-evaluation time (e.g. a `reduce`
/// accumulator growing one array level per iteration) has no adversarial
/// *document* behind it, so #998's input-side guards never see it -
/// `to_json`/`==` must each independently refuse to recurse past the
/// same limit rather than overflow the stack.
///
/// #6887: the marshal error names the first non-finite number in the order the writer visits
/// the entries (a sorted write visits them by key), with one wrap per node down to it.
#[test]
fn yq_non_finite_json_error_follows_the_writers_order_6887() {
    let wrap = "json: error calling MarshalJSON for type *yqlib.CandidateNode: ";
    let object = OwnedValue::object_from([
        ("b".to_string(), OwnedValue::Float(f64::INFINITY)),
        (
            "a".to_string(),
            OwnedValue::array_from(vec![OwnedValue::Float(f64::NAN)]),
        ),
    ]);
    // Insertion order meets `b` first, one level down: two wraps.
    assert_eq!(
        object.yq_non_finite_json_error(false),
        Some(format!("{wrap}{wrap}json: unsupported value: +Inf"))
    );
    // A sorted write meets `a` first, two levels down: three wraps.
    assert_eq!(
        object.yq_non_finite_json_error(true),
        Some(format!("{wrap}{wrap}{wrap}json: unsupported value: NaN"))
    );
    assert_eq!(OwnedValue::Int(1).yq_non_finite_json_error(true), None);
    assert_eq!(
        OwnedValue::go_non_finite_float_text(f64::NEG_INFINITY),
        "-Inf"
    );
}

/// Since #5497 jq's writer stops at jq's own print depth, writing the marker there, so
/// `to_json` never recurses as far as the limit; yq's writer prints the whole value and
/// keeps the guard.
#[test]
fn to_json_yq_panics_past_nesting_depth_limit_1005() {
    let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    // Under the limit: succeeds (doesn't panic).
    let _ = under.to_json_yq();

    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over.to_json_yq()));
    assert!(
        result.is_err(),
        "to_json_yq should panic at MAX_VALUE_TREE_DEPTH"
    );
    assert_eq!(
        over.to_json(),
        format!(
            "{}{SKIPPED_TOO_DEEP}{}",
            "[".repeat(JQ_MAX_PRINT_DEPTH + 1),
            "]".repeat(JQ_MAX_PRINT_DEPTH + 1)
        )
    );
}

/// jq's writer prints a value exactly [`JQ_MAX_PRINT_DEPTH`] levels down, scalars
/// included, and nothing below it (#5497).
#[test]
fn to_json_prints_the_marker_past_print_depth_5497() {
    let at = linear_array_nest(JQ_MAX_PRINT_DEPTH);
    assert_eq!(
        at.to_json(),
        format!(
            "{}null{}",
            "[".repeat(JQ_MAX_PRINT_DEPTH),
            "]".repeat(JQ_MAX_PRINT_DEPTH)
        )
    );
    let past = linear_array_nest(JQ_MAX_PRINT_DEPTH + 1);
    assert!(past.to_json().contains("[<skipped: too deep>]"));
    assert!(!past.to_json_yq().contains("skipped"));
    assert!(!past.to_json_input_bridge().contains("skipped"));
}

/// #3261: unlike `to_json` above, `to_json_for_reindex` is reached from
/// `reduce`/`foreach`'s own per-iteration reindex bridge with no CLI
/// boundary in between to `catch_unwind` it -- so, since #1371's own
/// documented contract for this shape
/// (`docs/compliance/jq/limitations.md`) is a clean `nesting depth
/// exceeds limit of 384` diagnostic at exit 5, it must report an
/// `EvalError` instead of panicking. Before this fix it panicked
/// uncaught (exit 101) via the exact same assert `to_json` still uses.
#[test]
fn to_json_for_reindex_reports_clean_error_past_nesting_depth_limit_3261() {
    let under = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    // Under the limit: succeeds.
    assert!(under.to_json_for_reindex::<JqSemantics>().is_ok());

    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let err = over
        .to_json_for_reindex::<JqSemantics>()
        .expect_err("to_json_for_reindex should report an error at MAX_VALUE_TREE_DEPTH");
    assert_eq!(err.to_string(), "nesting depth exceeds limit of 384");
}

/// #4154: a scalar root's bridge index is written directly rather than
/// built by the scanner. It must be the index `build_reindex` makes over
/// the same text -- IB, BP, rank directories, the bridge-token flag -- and
/// must read the same value back, for every kind of leaf the bridge spells
/// and for strings that cross the 64-byte word boundaries or hold
/// structural characters. Every container root must stay on the general
/// build.
#[test]
fn scalar_root_bridge_index_matches_the_general_build_4154() {
    use crate::json::JsonIndex;
    let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());
    let mut scalars = vec![
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Bool(false),
        OwnedValue::Int(0),
        OwnedValue::Int(-7),
        OwnedValue::Int(i64::MIN),
        OwnedValue::Float(1.5),
        OwnedValue::Float(-0.0),
        OwnedValue::Float(1e300 * 1e300),
        OwnedValue::Float(-1e300 * 1e300),
        OwnedValue::Float(f64::NAN),
        literal("1"),
        literal("1.0"),
        literal("1e400"),
        literal("100000000000000000000"),
        OwnedValue::String("".into()),
        OwnedValue::String("q\"b\\s\n\u{1}\u{7f}é😀".into()),
        OwnedValue::String("{}[],:\"[{".into()),
        OwnedValue::String("  padded  ".into()),
    ];
    // Escapes the writer emits (quote, backslash, newline, `\u00XX`) in
    // runs that straddle each word boundary.
    for n in [30, 31, 32, 33, 62, 63, 64, 65] {
        scalars.push(OwnedValue::String("\"".repeat(n).into()));
        scalars.push(OwnedValue::String("\\".repeat(n).into()));
        scalars.push(OwnedValue::String("\n\u{1}".repeat(n).into()));
    }
    for n in [60, 61, 62, 63, 64, 65, 126, 127, 128, 129, 1000] {
        scalars.push(OwnedValue::String("x".repeat(n).into()));
        scalars.push(OwnedValue::String(format!("{{{}", "[,]".repeat(n)).into()));
    }
    for value in &scalars {
        let doc = value.reindexed::<JqSemantics>().unwrap();
        let general = JsonIndex::build_reindex(doc.text().as_bytes());
        assert_eq!(doc.index.ib(), general.ib(), "IB for {:?}", doc.text());
        assert_eq!(doc.index.ib_len(), general.ib_len());
        for p in 0..=doc.index.ib_len() + 1 {
            assert_eq!(doc.index.ib_rank1(p), general.ib_rank1(p), "ib_rank1({p})");
        }
        assert!(format!("{:?}", doc.index).contains("bridge_tokens: true"));
        assert_eq!(doc.index.bp().words(), general.bp().words());
        assert_eq!(doc.index.bp().len(), general.bp().len());
        let general_root = general.root(doc.text().as_bytes());
        assert_eq!(
            format!("{:?}", doc.root().value()),
            format!("{:?}", general_root.value()),
            "root value for {:?}",
            doc.text()
        );
        assert!(doc.root().first_child().is_none());
        assert!(doc.root().next_sibling().is_none());
        assert!(!doc.registered, "a scalar has no storage to register");

        let bridge = value.input_bridge_doc();
        let general = JsonIndex::build_reindex(bridge.text().as_bytes());
        assert_eq!(bridge.index.ib(), general.ib());
        assert_eq!(bridge.index.bp().words(), general.bp().words());
        let plain = value.reindexed_without_provenance::<JqSemantics>().unwrap();
        let general = JsonIndex::build_reindex(plain.text().as_bytes());
        assert_eq!(plain.index.ib(), general.ib());
        assert_eq!(plain.index.bp().words(), general.bp().words());
    }
    // A container root is not a scalar: its bridge index is the general
    // build's, which this pins by the nodes it holds.
    let array = OwnedValue::array_from(vec![OwnedValue::Int(1)]);
    let doc = array.reindexed::<JqSemantics>().unwrap();
    assert!(doc.root().first_child().is_some());
    assert_eq!(doc.index.bp().len(), 4);
}

/// #4217: a scalar document's index buffers are recycled into the next
/// one. Whatever the dropped document left in them -- a longer interest
/// bitmap, a larger rank directory, stale bits -- must not reach the
/// next, whichever way the lengths run, and two documents alive at once
/// must still be told apart by `document_token` (which a shared index
/// would collapse: it is derived from the index's address).
#[cfg(feature = "std")]
#[test]
fn recycled_scalar_index_buffers_leave_no_trace_and_identity_is_kept_4217() {
    use crate::jq::document::DocumentCursor;
    let long = OwnedValue::String("x".repeat(1000).into());
    let short = OwnedValue::Int(7);
    let mid = OwnedValue::String("y".repeat(100).into());
    // Long, short and mid in every order, each pair twice: the first
    // document of a pair leaves its buffers behind and the second, of a
    // different length, must read as if built fresh.
    for (first, second) in [
        (&long, &short),
        (&short, &long),
        (&mid, &short),
        (&short, &mid),
        (&long, &mid),
        (&mid, &long),
    ] {
        drop(first.reindexed::<JqSemantics>().unwrap());
        let doc = second.reindexed::<JqSemantics>().unwrap();
        let fresh = crate::json::JsonIndex::build_reindex(doc.text().as_bytes());
        assert_eq!(doc.index.ib(), fresh.ib(), "IB after {first:?}");
        assert_eq!(doc.index.ib_len(), fresh.ib_len());
        for p in 0..=doc.index.ib_len() + 1 {
            assert_eq!(doc.index.ib_rank1(p), fresh.ib_rank1(p), "ib_rank1({p})");
        }
        assert_eq!(doc.index.bp().words(), fresh.bp().words());
        assert_eq!(doc.index.bp().len(), fresh.bp().len());
    }

    // Two live documents: distinct tokens, and a recycled one does not
    // take over a live neighbour's.
    let (a, b) = (
        OwnedValue::Int(5).reindexed::<JqSemantics>().unwrap(),
        OwnedValue::Int(6).reindexed::<JqSemantics>().unwrap(),
    );
    assert_ne!(a.root().document_token(), b.root().document_token());
    let (ta, tb) = (a.root().document_token(), b.root().document_token());
    drop(b);
    let c = OwnedValue::Int(8).reindexed::<JqSemantics>().unwrap();
    assert_eq!(a.root().document_token(), ta);
    assert_ne!(c.root().document_token(), ta);
    assert_eq!(a.text(), "5e0e1");
    assert_eq!(c.text(), "8e0e1");
    let _ = tb;
}

/// #4217: the free list is bounded, so a burst of live scalar documents
/// does not leave their buffers pinned afterwards, and a document with a
/// long token is not kept at all.
#[cfg(feature = "std")]
#[test]
fn scalar_index_pool_is_bounded_4217() {
    let live: Vec<ReindexedDoc> = (0..64)
        .map(|i| OwnedValue::Int(i).reindexed::<JqSemantics>().unwrap())
        .collect();
    drop(live);
    let before = scalar_index_pool::len();
    assert!(before <= scalar_index_pool::KEPT);
    assert!(before > 0, "the burst's buffers were kept");
    // 100 KB of token: its interest bitmap is 1,600 words, past `is_small`.
    drop(
        OwnedValue::String("z".repeat(100_000).into())
            .reindexed::<JqSemantics>()
            .unwrap(),
    );
    // The document took one set from the list (and grew it past keeping);
    // it gave nothing back.
    assert_eq!(scalar_index_pool::len(), before - 1, "a big index is kept");
}

/// #4219: `ReindexedDoc::new` takes `scalar_root` from the value's variant,
/// not from the text, so a serializer that ever wrapped or padded a scalar
/// (a BOM, a leading newline, a wrapper for a new variant) would be indexed
/// as a different document with no failure. Every non-container variant,
/// through every route that builds a `ReindexedDoc`, must write exactly one
/// token at offset 0, and the length-only index must equal the scanner's on
/// the interest bits, their rank at every position, and the parentheses.
///
/// The variant census below is an exhaustive `match` with no wildcard: a
/// new `OwnedValue` variant stops this test compiling until it has a case.
#[test]
fn every_scalar_variant_bridges_as_one_token_at_offset_zero_4219() {
    use crate::json::JsonIndex;
    let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());

    #[derive(Default)]
    struct Seen {
        null: bool,
        boolean: bool,
        int: bool,
        float: bool,
        nan_instance: bool,
        infinity: bool,
        number_literal: bool,
        string: bool,
    }
    let mut seen = Seen::default();

    let scalars = vec![
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Bool(false),
        OwnedValue::Int(0),
        OwnedValue::Int(-1),
        OwnedValue::Int(i64::MAX),
        OwnedValue::Int(i64::MIN),
        // A computed float spells its digits as the bridge's own token.
        OwnedValue::Float(0.0),
        OwnedValue::Float(-0.0),
        OwnedValue::Float(1.5),
        OwnedValue::Float(0.1 + 0.2),
        OwnedValue::Float(1e300),
        OwnedValue::Float(f64::MIN_POSITIVE),
        OwnedValue::Float(f64::INFINITY),
        OwnedValue::Float(f64::NEG_INFINITY),
        OwnedValue::Float(1e300 * 1e300),
        OwnedValue::Float(f64::NAN),
        OwnedValue::Float(-f64::NAN),
        OwnedValue::Float(f64::from_bits(0x7ff0_0000_0000_0001)),
        OwnedValue::fresh_nan_instance(false),
        OwnedValue::fresh_nan_instance(true),
        OwnedValue::document_nan_instance(false, 0x1000),
        literal("0"),
        literal("-0"),
        literal("1"),
        literal("1.0"),
        literal("1.50"),
        literal("1e2"),
        literal("1E-2"),
        literal("1e400"),
        literal("-1e400"),
        literal("1e-400"),
        literal("100000000000000000000"),
        literal("0.1000000000000000055511151231257827"),
        literal(&"9".repeat(400)),
        OwnedValue::String("".into()),
        OwnedValue::String(" ".into()),
        OwnedValue::String("\n".into()),
        OwnedValue::String("\u{feff}".into()),
        OwnedValue::String("[".into()),
        OwnedValue::String("{\"a\": [1, 2]}".into()),
        OwnedValue::String("1 2".into()),
        OwnedValue::String("q\"b\\s\n\u{1}\u{7f}é😀".into()),
        OwnedValue::String("x".repeat(200).into()),
    ];
    for value in &scalars {
        match value {
            OwnedValue::Null => seen.null = true,
            OwnedValue::Bool(_) => seen.boolean = true,
            OwnedValue::SpelledScalar(..) => unreachable!("not in the scalar table above"),
            OwnedValue::Int(_) => seen.int = true,
            OwnedValue::Float(f) if f.is_infinite() => seen.infinity = true,
            OwnedValue::Float(_) => seen.float = true,
            OwnedValue::NumberLiteral(NumberRepr::Float(f), _) if is_nan_instance(*f) => {
                seen.nan_instance = true;
            }
            OwnedValue::NumberLiteral(..) => seen.number_literal = true,
            OwnedValue::String(_) => seen.string = true,
            OwnedValue::Array(_) | OwnedValue::Object(_) => {
                panic!("a container is not a scalar root: {value:?}")
            }
        }
        assert!(value.is_scalar_root(), "{value:?}");

        // Every route that hands `ReindexedDoc::new` a `scalar_root` flag:
        // `reindexed` and `reindexed_without_provenance` (each under both
        // modes' spellings) and `input_bridge_doc`.
        let docs = [
            ("reindexed/jq", value.reindexed::<JqSemantics>().unwrap()),
            ("reindexed/yq", value.reindexed::<YqSemantics>().unwrap()),
            (
                "reindexed_without_provenance/jq",
                value.reindexed_without_provenance::<JqSemantics>().unwrap(),
            ),
            (
                "reindexed_without_provenance/yq",
                value.reindexed_without_provenance::<YqSemantics>().unwrap(),
            ),
            ("input_bridge_doc", value.input_bridge_doc()),
        ];
        for (route, doc) in &docs {
            let text = doc.text();
            let bytes = text.as_bytes();
            let what = format!("{route} of {value:?}: {text:?}");

            // One token at offset 0: not empty, nothing before or after it.
            assert!(!text.is_empty(), "empty text, {what}");
            assert_eq!(text, text.trim_matches([' ', '\n', '\t', '\r']), "{what}");
            assert!(!text.starts_with('\u{feff}'), "BOM, {what}");

            // The scanner, which reads the text rather than the variant,
            // must see that one token too -- a second token or a container
            // would show as another interest bit or a longer BP.
            let general = JsonIndex::build_reindex(bytes);
            assert_eq!(general.ib_rank1(general.ib_len()), 1, "{what}");
            assert_eq!(general.ib()[0] & 1, 1, "interest bit at 0, {what}");
            assert_eq!(general.bp().len(), 2, "one leaf pair, {what}");

            let index = &doc.index;
            assert_eq!(index.ib_len(), general.ib_len(), "{what}");
            assert_eq!(index.ib(), general.ib(), "IB, {what}");
            for p in 0..=general.ib_len() + 1 {
                assert_eq!(
                    index.ib_rank1(p),
                    general.ib_rank1(p),
                    "ib_rank1({p}), {what}"
                );
            }
            assert_eq!(index.bp().len(), general.bp().len(), "BP len, {what}");
            assert_eq!(index.bp().words(), general.bp().words(), "BP, {what}");
            assert!(
                format!("{index:?}").contains("bridge_tokens: true"),
                "{what}"
            );
            assert!(
                !doc.registered,
                "a scalar has no storage to register, {what}"
            );
        }
    }

    // Every variant had a case; the match above has no wildcard, so a new
    // variant fails to compile before this can pass vacuously.
    let Seen {
        null,
        boolean,
        int,
        float,
        nan_instance,
        infinity,
        number_literal,
        string,
    } = seen;
    assert!(
        null && boolean && int && float && nan_instance && infinity && number_literal && string
    );
}

/// #3479: the reindex bridge text is written in one pass now; it must be the
/// bytes the nested per-node form wrote, for every kind of leaf the bridge
/// has a spelling for (computed floats, NaN instances, infinities, number
/// literals, escapes) and for the depth error at the limit.
#[test]
fn reindex_text_matches_the_nested_form_3479() {
    let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());
    let leaves = vec![
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Bool(false),
        OwnedValue::Int(0),
        OwnedValue::Int(i64::MIN),
        OwnedValue::Int(i64::MAX),
        OwnedValue::Float(1.5),
        OwnedValue::Float(-0.0),
        OwnedValue::Float(1e300 * 1e300),
        OwnedValue::Float(-1e300 * 1e300),
        OwnedValue::Float(f64::NAN),
        literal("1"),
        literal("1.0"),
        literal("1e100"),
        // #1071: a document non-finite rides the bridge as its numbered token.
        OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".NaN".into()),
        OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-.INF".into()),
        literal("-0.0"),
        literal("1e400"),
        literal("100000000000000000000"),
        OwnedValue::String("".into()),
        OwnedValue::String("plain".into()),
        OwnedValue::String("q\"b\\s\n\r\t\u{8}\u{c}\u{1}\u{7f}é😀".into()),
    ];
    let mut values = leaves.clone();
    values.push(OwnedValue::array_from(leaves.clone()));
    values.push(OwnedValue::array_from(vec![]));
    values.push(OwnedValue::object_from(vec![]));
    values.push(OwnedValue::object_from(
        leaves
            .iter()
            .enumerate()
            .map(|(i, v)| (format!("k\"{i}\n"), v.clone()))
            .collect::<Vec<_>>(),
    ));
    values.push(OwnedValue::object_from([
        (
            "a".to_string(),
            OwnedValue::array_from(vec![
                OwnedValue::object_from([("b".to_string(), OwnedValue::array_from(leaves))]),
                OwnedValue::array_from(vec![OwnedValue::array_from(vec![])]),
            ]),
        ),
        (String::new(), OwnedValue::object_from(vec![])),
    ]));
    for value in &values {
        for (jq, yq) in [
            (
                value.to_json_for_reindex::<JqSemantics>(),
                value.to_json_for_reindex_at_depth::<JqSemantics>(0),
            ),
            (
                value.to_json_for_reindex::<YqSemantics>(),
                value.to_json_for_reindex_at_depth::<YqSemantics>(0),
            ),
        ] {
            assert_eq!(jq.expect("shallow"), yq.expect("shallow"), "{value:?}");
        }
    }
    for depth in [MAX_VALUE_TREE_DEPTH - 1, MAX_VALUE_TREE_DEPTH] {
        let nest = linear_array_nest(depth);
        let new = nest.to_json_for_reindex::<JqSemantics>();
        let old = nest.to_json_for_reindex_at_depth::<JqSemantics>(0);
        match (new, old) {
            (Ok(a), Ok(b)) => assert_eq!(a, b),
            (Err(a), Err(b)) => assert_eq!(a.to_string(), b.to_string()),
            (a, b) => panic!("depth {depth}: {a:?} vs {b:?}"), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- this is the failure message for the assertion this test exists to make: the two serializers disagreeing on whether a nest is too deep (#3479)"
        }
    }
}

/// #6899: yq's JSON text for the text `08` depends on the number it is the literal of: the float
/// a YAML document wrote (`8.0`, #6866) or the integer an explicit `!!int` forced (`8`). Every
/// writer a yq JSON caller reaches asks with the repr, and the other conventions ignore it.
#[test]
fn yq_json_text_of_a_zero_padded_literal_follows_its_repr_6899() {
    let float = OwnedValue::NumberLiteral(NumberRepr::Float(8.0), "08".into());
    let int = OwnedValue::NumberLiteral(NumberRepr::Int(8), "08".into());
    let negative = OwnedValue::NumberLiteral(NumberRepr::Float(-9.0), "-09".into());
    let wide = OwnedValue::NumberLiteral(NumberRepr::Float(18.0), "0018".into());
    let kept = OwnedValue::NumberLiteral(NumberRepr::Int(7), "007".into());
    for (value, want) in [
        (&float, "8.0"),
        (&int, "8"),
        (&negative, "-9.0"),
        (&wide, "18.0"),
        (&kept, "7"),
    ] {
        assert_eq!(value.to_json_yq(), want, "{value:?}");
        assert_eq!(
            crate::jq::stream::owned_value_to_yq_json_string(value, 0),
            want,
            "{value:?}"
        );
    }
    // Every other convention keeps what it did: the spelling, or jq's reformatting of it.
    assert_eq!(crate::jq::stream::real_output_finite_literal(b"08"), "08");
    assert_eq!(float.to_json_jq_preserve(), "08");
    assert_eq!(int.to_json_jq_preserve(), "08");
}

/// #5549: the printer's text is written in one pass now; it must be the bytes the nested
/// per-node form wrote, under each of the four conventions its callers pass (jq's printer,
/// the input bridge, `--preserve-input`, yq), for every kind of leaf, for the depth marker
/// jq's writer prints past [`JQ_MAX_PRINT_DEPTH`], and for the panic at the tree limit.
///
/// #5594: the printer takes each number convention in its appending form, and the nested
/// form keeps the `String` one, so the two forms of every convention are compared here too.
#[test]
fn printer_text_matches_the_nested_form_5549() {
    type Convention = (
        bool,
        fn(&[u8], bool) -> String,
        fn(&mut String, &str, bool),
        fn(f64) -> String,
        fn(bool) -> &'static str,
        fn(f64) -> String,
        fn(&mut String, f64),
    );
    let conventions: [Convention; 4] = [
        (
            true,
            |raw, _| format_number_jq_compat(raw),
            push_number_jq_compat,
            jq_bare_float_display,
            infinite_float_preview_text,
            printed_nan,
            push_printed_nan,
        ),
        (
            false,
            |raw, _| input_bridge_literal_text(raw),
            push_input_bridge_literal_text,
            jq_bare_float_display,
            overflow_literal_text,
            nan_instance_token,
            push_nan_instance_token,
        ),
        (
            true,
            |raw, _| crate::jq::stream::real_output_finite_literal(raw),
            crate::jq::stream::push_real_output_finite_literal,
            jq_bare_float_display,
            infinite_float_preview_text,
            printed_nan,
            push_printed_nan,
        ),
        (
            false,
            crate::jq::stream::yq_json_finite_literal,
            crate::jq::stream::push_yq_json_finite_literal,
            crate::yaml::format_float_yq,
            yq_infinite_float_json_text,
            printed_nan,
            push_printed_nan,
        ),
    ];
    let literal = |text: &str| OwnedValue::from_number_bytes::<JqSemantics>(text.as_bytes());
    let leaves = vec![
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Bool(false),
        OwnedValue::Int(0),
        OwnedValue::Int(i64::MIN),
        OwnedValue::Int(i64::MAX),
        OwnedValue::Float(1.5),
        OwnedValue::Float(-0.0),
        OwnedValue::Float(1e300 * 1e300),
        OwnedValue::Float(-1e300 * 1e300),
        OwnedValue::Float(f64::NAN),
        literal("1"),
        literal("1.0"),
        literal("1e100"),
        literal("-0.0"),
        literal("1e400"),
        literal("0.0000001"),
        literal("100000000000000000000"),
        // #6899: the same text as a float (`08`, a document) and as an integer (`!!int 08`).
        OwnedValue::NumberLiteral(NumberRepr::Float(8.0), "08".into()),
        OwnedValue::NumberLiteral(NumberRepr::Int(8), "08".into()),
        // #5594: spellings the appending jq formatter copies (canonical) and ones it has to
        // hand to the formatter (a leading zero or `+`, no integer part, an exponent).
        literal("-12"),
        literal("0.50"),
        OwnedValue::NumberLiteral(NumberRepr::Int(7), "007".into()),
        OwnedValue::NumberLiteral(NumberRepr::Int(5), "+5".into()),
        OwnedValue::NumberLiteral(NumberRepr::Float(0.5), ".5".into()),
        OwnedValue::NumberLiteral(NumberRepr::Float(-7.5), "-007.5".into()),
        OwnedValue::NumberLiteral(NumberRepr::Float(1e2), "1E2".into()),
        OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".NaN".into()),
        OwnedValue::NumberLiteral(NumberRepr::Float(f64::INFINITY), ".inf".into()),
        OwnedValue::NumberLiteral(NumberRepr::Float(f64::NEG_INFINITY), "-.INF".into()),
        OwnedValue::String("".into()),
        OwnedValue::String("plain".into()),
        OwnedValue::String("q\"b\\s\n\r\t\u{8}\u{c}\u{1}\u{7f}é😀".into()),
    ];
    let mut values = leaves.clone();
    values.push(OwnedValue::array_from(leaves.clone()));
    values.push(OwnedValue::array_from(vec![]));
    values.push(OwnedValue::object_from(vec![]));
    values.push(OwnedValue::object_from(
        leaves
            .iter()
            .enumerate()
            .map(|(i, v)| (format!("k\"{i}\n"), v.clone()))
            .collect::<Vec<_>>(),
    ));
    values.push(OwnedValue::object_from([
        (
            "a".to_string(),
            OwnedValue::array_from(vec![
                OwnedValue::object_from([("b".to_string(), OwnedValue::array_from(leaves))]),
                OwnedValue::array_from(vec![OwnedValue::array_from(vec![])]),
            ]),
        ),
        (String::new(), OwnedValue::object_from(vec![])),
    ]));
    // Past jq's print depth the jq printers write the marker for the subtree and the
    // others keep writing; both must agree with the nested form on where that is.
    for depth in [
        JQ_MAX_PRINT_DEPTH - 1,
        JQ_MAX_PRINT_DEPTH,
        JQ_MAX_PRINT_DEPTH + 3,
    ] {
        values.push(linear_array_nest(depth));
    }
    for value in &values {
        for (jq_printer, finite, push_finite, float, infinite, nan, push_nan) in conventions {
            assert_eq!(
                value.to_json_at_depth(0, jq_printer, push_finite, float, infinite, push_nan),
                value.to_json_nested_at_depth(0, jq_printer, finite, float, infinite, nan),
                "{value:?}"
            );
        }
    }
    // And from a nonzero depth, which is how the reindex bridge's fallback arrives.
    for (jq_printer, finite, push_finite, float, infinite, nan, push_nan) in conventions {
        let leaf = OwnedValue::Float(2.5);
        assert_eq!(
            leaf.to_json_at_depth(7, jq_printer, push_finite, float, infinite, push_nan),
            leaf.to_json_nested_at_depth(7, jq_printer, finite, float, infinite, nan)
        );
    }
    let over = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    for form in [false, true] {
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            if form {
                over.to_json_nested_at_depth(
                    0,
                    false,
                    |raw, _| format_number_jq_compat(raw),
                    jq_bare_float_display,
                    infinite_float_preview_text,
                    printed_nan,
                )
            } else {
                over.to_json_at_depth(
                    0,
                    false,
                    push_number_jq_compat,
                    jq_bare_float_display,
                    infinite_float_preview_text,
                    push_printed_nan,
                )
            }
        }));
        assert!(
            result.is_err(),
            "nested form: {form}; both forms panic at MAX_VALUE_TREE_DEPTH (#1005)"
        );
    }
}

/// #1005: `==` recurses through a private depth-tracked helper instead
/// of delegating to `Vec`'s/`IndexMap`'s own `==` (which would silently
/// reset the depth count every level) - confirm the guard actually
/// fires through the `PartialEq` impl, not just when called directly.
#[test]
fn eq_panics_past_nesting_depth_limit_1005() {
    let under_a = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    let under_b = linear_array_nest(MAX_VALUE_TREE_DEPTH - 1);
    assert_eq!(under_a, under_b);

    let over_a = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let over_b = linear_array_nest(MAX_VALUE_TREE_DEPTH);
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| over_a == over_b));
    assert!(result.is_err(), "== should panic at MAX_VALUE_TREE_DEPTH");
}

/// #3212: jq 1.7.1 renders a plain decimal with decNumber's
/// to-scientific-string rule, so an adjusted exponent below -6 prints in
/// scientific notation, trailing zeros kept. Every row captured from
/// `/usr/bin/jq` 1.7.1 as `echo <literal> | jq -c .`.
#[test]
fn plain_decimal_follows_decnumber_notation_3212() {
    for (literal, jq) in [
        ("0.0000001", "1E-7"),
        ("0.00000012", "1.2E-7"),
        ("-0.0000001", "-1E-7"),
        ("0.000000100", "1.00E-7"),
        ("0.0000000", "0E-7"),
        ("-0.0000000", "-0E-7"),
        ("0.0000001000", "1.000E-7"),
        ("00.0000001", "1E-7"),
        (".0000001", "1E-7"),
        ("0.00000000000000000000001", "1E-23"),
        ("0.000001", "0.000001"),
        ("0.0000010", "0.0000010"),
        ("0.000000", "0.000000"),
        ("0.0000100", "0.0000100"),
        ("1.0000001", "1.0000001"),
        ("10.0000001", "10.0000001"),
        ("0.10", "0.10"),
    ] {
        assert_eq!(format_number_jq_compat(literal.as_bytes()), jq, "{literal}");
    }
    // Long enough that no `f64` could hold the exponent's context.
    let long = format!("0.{}1", "0".repeat(200_000));
    assert_eq!(format_number_jq_compat(long.as_bytes()), "1E-200001");
}

/// #2206: the fast-path predicate must agree with the formatter it
/// predicts, on every spelling either of them has an opinion about.
///
/// `is_jq_canonical_number` restates part of
/// `format_number_jq_compat`'s rules so a writer can skip its
/// allocation. That is the "duplicated predicates diverge silently"
/// shape `CLAUDE.md` warns about (#106), and the divergence here would
/// be *silent wrong output* -- a number echoed verbatim that jq would
/// have reformatted. This asserts the exact contract the fast path
/// relies on: `true` implies the formatter is the identity.
///
/// The reverse is deliberately not asserted. The predicate is allowed
/// to be conservative (say `false` where the formatter happens to be
/// the identity anyway); that only costs an allocation, never
/// correctness. Rows below marked `conservative` are exactly those.
#[test]
fn is_jq_canonical_number_agrees_with_the_formatter_2206() {
    let corpus = [
        // plain canonical spellings -- the case the fast path exists for
        "0",
        "1",
        "42",
        "-7",
        "1000",
        "0.5",
        "-0.25",
        "12.345",
        "0.10",
        "-0",
        "123456789012345678",
        "9.999",
        // not canonical: the formatter rewrites these
        "007",
        "+7",
        "-007",
        "0007.5",
        ".5",
        "-.5",
        "00",
        "+0.5",
        // decNumber's adjusted-exponent boundary for a plain decimal
        // (#3212): `0.000001`/`0.000000` stay plain, one more zero goes
        // scientific
        "0.000001",
        "0.0000010",
        "0.000000",
        "0.0000001",
        "0.00000012",
        "-0.0000001",
        "0.000000100",
        "0.0000000",
        "-0.0000000",
        "10.0000001",
        // exponent forms: the formatter has its own path for these
        "1e100",
        "1E5",
        "1e-3",
        "-2.5e+10",
        "1E+100",
        // degenerate / lenient spellings the scanner can still hand
        // over. `1.`/`01.` are the ones that matter most: the formatter
        // is the *identity* on them, so a predicate checked only against
        // it would call them canonical -- but jq prints `1`, because the
        // writer's real fallback for an RFC-invalid span is
        // `from_number_bytes`, not the formatter. That is the bug the
        // first version of this fix shipped.
        "",
        "1.",
        "01.",
        "-1.",
        "1.2.3",
        "-",
        "abc",
    ];
    for raw in corpus {
        let bytes = raw.as_bytes();
        let claims_canonical = is_jq_canonical_number(bytes);
        // The writer runs the predicate *ahead* of its
        // `is_valid_number` gate, so "claims canonical" must imply
        // "is a valid number" -- otherwise a scanner-lenient span
        // (`1.`, `007`, `.5`, `1.2.3`) would be echoed verbatim where
        // jq reformats it. This is the half the first version of this
        // fix got wrong (`{"a":1.}` printed `1.`), so assert it
        // directly rather than letting the skip below hide it.
        assert!(
            !claims_canonical || crate::json::validate::is_valid_number(bytes),
            "is_jq_canonical_number({raw:?}) accepted a span \
                 `is_valid_number` rejects -- the writer would echo it \
                 verbatim, ahead of the fallback that sanitizes it"
        );
        // Beyond that implication the formatter has no opinion worth
        // comparing on an invalid span: it is the identity on `1.`,
        // while the writer's actual fallback (`from_number_bytes`)
        // renders `1`.
        if !crate::json::validate::is_valid_number(bytes) {
            continue;
        }
        let formatted = format_number_jq_compat(bytes);
        if claims_canonical {
            assert_eq!(
                formatted, raw,
                "is_jq_canonical_number({raw:?}) said the formatter is the \
                     identity, but it returned {formatted:?} -- the fast path \
                     would emit {raw:?} where jq prints {formatted:?}"
            );
        }
    }
}

/// The predicate must actually fire on ordinary numbers, or #2206's
/// fast path is dead code that still passes the agreement test above.
#[test]
fn is_jq_canonical_number_accepts_ordinary_spellings_2206() {
    for raw in ["0", "1", "42", "-7", "0.5", "-0.25", "12.345", "0.10"] {
        assert!(
            is_jq_canonical_number(raw.as_bytes()),
            "{raw:?} is jq-canonical and must take the allocation-free path"
        );
    }
    for raw in ["007", "+7", ".5", "1e100", "1E+100"] {
        assert!(
            !is_jq_canonical_number(raw.as_bytes()),
            "{raw:?} is reformatted by jq and must not take the fast path"
        );
    }
}

// -- #1360: structural identity vs jq value equality ------------------

/// The four places `identical` must be *stricter* than `==`, which is
/// the whole reason it exists: each of these pairs is jq-equal and does
/// not render the same way.
#[test]
fn identical_is_stricter_than_jq_equality_1360() {
    let looser = [
        // NaN is the case that motivated this: `==` says it differs from
        // itself, so an anchored `.nan` reported a divergence that never
        // happened.
        (
            OwnedValue::Float(f64::NAN),
            OwnedValue::Float(f64::NAN),
            true,
        ),
        // ...and these are jq-equal but render differently.
        (OwnedValue::Float(-0.0), OwnedValue::Float(0.0), false),
        (OwnedValue::Int(1), OwnedValue::Float(1.0), false),
        (
            OwnedValue::Int(1),
            OwnedValue::NumberLiteral(NumberRepr::Int(1), "1".into()),
            false,
        ),
    ];
    for (a, b, want) in looser {
        assert_eq!(
            a.identical(&b),
            want,
            "identical({a:?}, {b:?}) should be {want}"
        );
    }

    // The `==` answers these differ from, stated explicitly so a change
    // to either rule shows up here.
    assert_ne!(OwnedValue::Float(f64::NAN), OwnedValue::Float(f64::NAN));
    assert_eq!(OwnedValue::Float(-0.0), OwnedValue::Float(0.0));
    assert_eq!(OwnedValue::Int(1), OwnedValue::Float(1.0));
}

/// A `NumberLiteral` keeps its own source spelling, so two that parse to
/// the same number are not identical unless the text matches too.
#[test]
fn identical_compares_number_literal_spelling_1360() {
    let lit = |r, t: &str| OwnedValue::NumberLiteral(r, t.into());
    assert!(lit(NumberRepr::Float(1.0), "1.0").identical(&lit(NumberRepr::Float(1.0), "1.0")));
    assert!(!lit(NumberRepr::Float(1.0), "1.0").identical(&lit(NumberRepr::Float(1.0), "1.00")));
    assert!(!lit(NumberRepr::Int(1), "1").identical(&lit(NumberRepr::Float(1.0), "1.0")));
    // NaN inside a literal repr is still reflexive under bit equality.
    assert!(lit(NumberRepr::Float(f64::NAN), ".nan")
        .identical(&lit(NumberRepr::Float(f64::NAN), ".nan")));
}

/// Containers recurse, and objects compare key **order** too: the emitter
/// writes fields in order, so two orderings do not render identically
/// even though jq considers them equal.
#[test]
fn identical_recurses_and_respects_key_order_1360() {
    let nan_arr = || OwnedValue::array_from(vec![OwnedValue::Float(f64::NAN)]);
    assert!(nan_arr().identical(&nan_arr()));
    assert_ne!(nan_arr(), nan_arr(), "jq equality still says otherwise");

    let obj = |pairs: &[(&str, i64)]| {
        OwnedValue::Object(
            pairs
                .iter()
                .map(|(k, v)| ((*k).to_string(), OwnedValue::Int(*v)))
                .collect(),
        )
    };
    assert!(obj(&[("a", 1), ("b", 2)]).identical(&obj(&[("a", 1), ("b", 2)])));
    assert!(!obj(&[("a", 1), ("b", 2)]).identical(&obj(&[("b", 2), ("a", 1)])));
    // IndexMap equality is order-independent, so `==` disagrees here.
    assert_eq!(obj(&[("a", 1), ("b", 2)]), obj(&[("b", 2), ("a", 1)]));
    // Length and key names still matter.
    assert!(!obj(&[("a", 1)]).identical(&obj(&[("a", 1), ("b", 2)])));
    assert!(!obj(&[("a", 1)]).identical(&obj(&[("z", 1)])));
}

/// Every ordinary value is identical to itself -- the property the gate
/// actually relies on, and the one `==` broke for NaN.
#[test]
fn identical_is_reflexive_for_every_variant_1360() {
    for v in [
        OwnedValue::Null,
        OwnedValue::Bool(true),
        OwnedValue::Bool(false),
        OwnedValue::Int(0),
        OwnedValue::Int(-7),
        OwnedValue::Float(0.0),
        OwnedValue::Float(-0.0),
        OwnedValue::Float(f64::INFINITY),
        OwnedValue::Float(f64::NEG_INFINITY),
        OwnedValue::Float(f64::NAN),
        OwnedValue::NumberLiteral(NumberRepr::Float(f64::NAN), ".nan".into()),
        OwnedValue::String(String::new().into()),
        OwnedValue::String("s".into()),
        OwnedValue::array(),
        OwnedValue::Object(indexmap::IndexMap::new().into()),
    ] {
        assert!(v.identical(&v), "not reflexive: {v:?}");
    }
}

/// Levels deep enough that one native frame of drop glue per level
/// overflows the 2 MiB stack a test thread gets, in a debug build.
const DEEP_5782: usize = 400_000;

fn nest_object_5782(depth: usize) -> OwnedValue {
    let mut value = OwnedValue::Object(ObjectMap::new());
    for _ in 0..depth {
        value = OwnedValue::object_from([("a".to_string(), value)]);
    }
    value
}

/// Dropping a unique array, object, or alternating chain of them is
/// iterative: a recursive drop glue overflows this thread's stack
/// (#5782).
#[test]
fn dropping_a_deep_unique_value_does_not_overflow_the_stack_5782() {
    drop(linear_array_nest(DEEP_5782));
    drop(nest_object_5782(DEEP_5782));
    let mut value = OwnedValue::Null;
    for level in 0..DEEP_5782 {
        value = if level % 2 == 0 {
            OwnedValue::array_from(vec![OwnedValue::Int(1), value, OwnedValue::Null])
        } else {
            OwnedValue::object_from([
                ("x".to_string(), OwnedValue::Bool(true)),
                ("a".to_string(), value),
            ])
        };
    }
    drop(value);
}

/// A repeated key's earlier entries (the shadows, yq mode) hold values
/// too, and the teardown reaches them: here every level of the chain is
/// held *only* by the shadow of its parent's repeated key.
#[test]
fn dropping_a_deep_chain_held_by_shadows_does_not_overflow_5782() {
    let mut value = OwnedValue::Null;
    for _ in 0..DEEP_5782 {
        let mut map = ObjectMap::new();
        map.insert("k".to_string(), value);
        map.push_occurrence("k".to_string(), OwnedValue::Null);
        value = OwnedValue::Object(map);
    }
    assert_eq!(
        value.as_object_mut().expect("an object").occurrence_len(),
        2
    );
    drop(value);
}

/// A handle that shares its storage only decrements: the last handle
/// still sees every level, and tears the chain down when it goes.
#[test]
fn dropping_one_of_two_handles_leaves_the_deep_value_intact_5782() {
    let first = linear_array_nest(DEEP_5782);
    let second = first.clone();
    drop(first);
    let mut depth = 0usize;
    let mut cursor = &second;
    while let OwnedValue::Array(items) = cursor {
        let Some(next) = items.first() else { break };
        depth += 1;
        cursor = next;
    }
    assert_eq!(depth, DEEP_5782);
    drop(second);
}

/// An element type that opts out of the iterative teardown, as `JqValue`
/// does: the container's `Drop` is a no-op for it and every provided
/// `Teardown` method answers "nothing to do".
struct Plain;

impl Teardown for Plain {}

#[test]
fn an_element_type_without_the_teardown_leaves_the_default_methods_inert_5782() {
    let mut plain = Plain;
    let mut parent = None;
    assert!(!plain.is_unique_container());
    assert!(!plain.is_nonempty_container());
    assert!(matches!(
        plain.teardown_step(&mut parent),
        TeardownStep::Done
    ));
    assert!(plain.teardown_pop_parent().is_none());
    drop(ArrayOf::from(vec![Plain, Plain]));
}

/// The teardown's own entry points decline what they do not own: a
/// scalar has no children, and a shared array's elements are left to the
/// handle that still holds them.
#[test]
fn detaching_a_scalar_or_a_shared_array_changes_nothing_5782() {
    let mut parent = None;
    let mut scalar = OwnedValue::Int(1);
    assert!(!scalar.is_unique_container());
    assert!(matches!(
        scalar.teardown_step(&mut parent),
        TeardownStep::Done
    ));
    assert!(scalar.teardown_pop_parent().is_none());
    assert_eq!(scalar, OwnedValue::Int(1));

    let mut first = ArrayVec::from(vec![linear_array_nest(2)]);
    let second = first.clone();
    assert!(matches!(
        first.teardown_step(&mut parent),
        TeardownStep::Done
    ));
    assert!(first.teardown_pop_parent().is_none());
    assert_eq!(first, second);
}

/// Two handles on the same child at every level (`[S, S]`): whichever
/// is released first only decrements, and the last one must still be
/// torn down iteratively rather than by the glue.
#[test]
fn dropping_a_diamond_of_shared_children_does_not_overflow_5782() {
    let mut array = OwnedValue::Null;
    let mut object = OwnedValue::Null;
    for _ in 0..DEEP_5782 {
        array = OwnedValue::array_from(vec![array.clone(), array]);
        object =
            OwnedValue::object_from([("a".to_string(), object.clone()), ("b".to_string(), object)]);
    }
    drop(array);
    drop(object);
}

/// Stepping a unique container with a single unique container child
/// tail-calls into that child and leaves the container empty, side list
/// included, so its own drop returns at once instead of scanning scalars
/// a second time.
#[test]
fn detaching_children_leaves_a_unique_container_empty_5782() {
    let mut parent = None;
    let mut array = OwnedValue::array_from(vec![
        OwnedValue::Int(1),
        linear_array_nest(2),
        OwnedValue::array(),
    ]);
    assert!(
        matches!(array.teardown_step(&mut parent), TeardownStep::Tail(_)),
        "single unique non-empty container child tail-calls"
    );
    assert_eq!(array, OwnedValue::array());

    let mut map = ObjectMap::new();
    map.insert("k".to_string(), nest_object_5782(2));
    map.push_occurrence("k".to_string(), OwnedValue::Int(2));
    let mut object = OwnedValue::Object(map);
    assert!(matches!(
        object.teardown_step(&mut parent),
        TeardownStep::Tail(_)
    ));
    let map = object.as_object_mut().expect("an object");
    assert!(!map.has_entries(), "map and side list both dropped");
}

/// The drop-depth count is given back however a drop ends: within the
/// limit, past it in iterative teardown, or started with every level
/// already taken, when the whole value tears down iteratively from its
/// root.
#[test]
#[cfg(feature = "std")]
fn the_drop_depth_count_is_restored_after_every_drop_5782() {
    assert_eq!(drop_depth::current(), 0);
    drop(linear_array_nest(drop_depth::LIMIT as usize - 1));
    drop(linear_array_nest(DEEP_5782));
    drop(nest_object_5782(DEEP_5782));
    assert_eq!(drop_depth::current(), 0);

    let mut held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
    assert_eq!(held.len(), drop_depth::LIMIT as usize);
    drop(linear_array_nest(DEEP_5782));
    drop(nest_object_5782(DEEP_5782));
    assert_eq!(drop_depth::current(), drop_depth::LIMIT);
    while let Some(level) = held.pop() {
        drop(level);
    }
    assert_eq!(drop_depth::current(), 0);
}

/// An array of many deep chains is torn down without a per-level frame
/// and without losing track of any of them.
#[test]
fn dropping_a_wide_array_of_deep_values_does_not_overflow_5782() {
    let chains: Vec<OwnedValue> = (0..64).map(|_| linear_array_nest(DEEP_5782 / 16)).collect();
    drop(OwnedValue::array_from(chains));
}

/// The by-value conversions still hand back every element after the
/// wrapper gained a `Drop`.
#[test]
fn by_value_conversions_still_move_the_contents_out_5782() {
    let items = ArrayVec::from(vec![OwnedValue::Int(1), linear_array_nest(3)]);
    let vec = items.into_vec();
    assert_eq!(vec.len(), 2);

    let map = ObjectMap::from(indexmap::IndexMap::from([(
        "a".to_string(),
        nest_object_5782(3),
    )]));
    let entries: Vec<_> = map.into_iter().collect();
    assert_eq!(entries.len(), 1);
}

/// Deep branching spines (`[[$x], .]`, `[., [$x]]`, `[[$x], ., [$x]]`,
/// objects, large indexed objects, shadows, wide arrays, balanced trees,
/// windows, and shared DAGs) tear down iteratively without allocating a
/// heap worklist and without leaking any leaf (#8129).
#[test]
fn dropping_deep_branching_trees_releases_every_leaf_without_overflow_8129() {
    let sentinel = OwnedValue::array_from(vec![OwnedValue::Int(0)]);
    let leaf = || OwnedValue::array_from(vec![sentinel.clone()]);
    let handles = || match &sentinel {
        OwnedValue::Array(arr) => arr.handles(),
        _ => unreachable!(),
    };

    // Right-leaning (`[[leaf], .]`), left-leaning (`[., [leaf]]`),
    // middle (`[[leaf], ., [leaf]]`), and alternating container spines.
    let mut right = OwnedValue::Null;
    let mut left = OwnedValue::Null;
    let mut middle = OwnedValue::Null;
    let mut alternating = OwnedValue::Null;
    for level in 0..DEEP_5782 {
        right = OwnedValue::array_from(vec![leaf(), right]);
        left = OwnedValue::array_from(vec![left, leaf()]);
        middle = OwnedValue::array_from(vec![leaf(), middle, leaf()]);
        alternating = if level % 2 == 0 {
            OwnedValue::array_from(vec![leaf(), alternating])
        } else {
            OwnedValue::array_from(vec![alternating, leaf()])
        };
    }
    drop(right);
    drop(left);
    drop(middle);
    drop(alternating);
    assert_eq!(handles(), 1, "every array-spine leaf was released");

    // Deep object spines (right-leaning, left-leaning, large >16 fields).
    let mut obj_right = OwnedValue::Null;
    let mut obj_left = OwnedValue::Null;
    for _ in 0..DEEP_5782 {
        obj_right =
            OwnedValue::object_from([("a".to_string(), leaf()), ("b".to_string(), obj_right)]);
        obj_left =
            OwnedValue::object_from([("a".to_string(), obj_left), ("b".to_string(), leaf())]);
    }
    drop(obj_right);
    drop(obj_left);
    assert_eq!(handles(), 1, "every small-object-spine leaf was released");

    let mut large_obj = OwnedValue::Null;
    for _ in 0..4_000 {
        let mut map = ObjectMap::new();
        for i in 0..=field_map::SMALL_FIELDS {
            map.insert(format!("k{i}"), OwnedValue::Int(i as i64));
        }
        map.insert("leaf".to_string(), leaf());
        map.insert("next".to_string(), large_obj);
        large_obj = OwnedValue::Object(map);
    }
    drop(large_obj);
    assert_eq!(handles(), 1, "every large-object-spine leaf was released");

    // Deep object spine carrying multiple container shadows AND a container map entry.
    let mut shadowed = OwnedValue::Null;
    for _ in 0..20_000 {
        let mut map = ObjectMap::new();
        map.insert("k".to_string(), leaf());
        map.push_occurrence("k".to_string(), shadowed);
        map.push_occurrence("k".to_string(), leaf());
        shadowed = OwnedValue::Object(map);
    }
    drop(shadowed);
    assert_eq!(handles(), 1, "every shadowed-object leaf was released");

    // Wide array of containers and a balanced binary tree past `drop_depth::LIMIT`.
    let wide: Vec<OwnedValue> = (0..50_000).map(|_| leaf()).collect();
    let mut nested_wide = OwnedValue::array_from(wide);
    fn make_balanced(depth: usize, leaf: &impl Fn() -> OwnedValue) -> OwnedValue {
        if depth == 0 {
            leaf()
        } else {
            OwnedValue::array_from(vec![
                make_balanced(depth - 1, leaf),
                make_balanced(depth - 1, leaf),
            ])
        }
    }
    let mut nested_balanced = make_balanced(13, &leaf);
    for _ in 0..300 {
        nested_wide = OwnedValue::array_from(vec![nested_wide]);
        nested_balanced = OwnedValue::array_from(vec![nested_balanced]);
    }
    drop(nested_wide);
    drop(nested_balanced);
    assert_eq!(
        handles(),
        1,
        "every wide-array and balanced-tree leaf was released"
    );

    // Sliced array windows whose hidden elements outside the window hold deep unique chains.
    let mut windowed = OwnedValue::Null;
    for _ in 0..4_000 {
        let arr = ArrayVec::from(vec![leaf(), windowed, leaf()]).slice(1..2);
        windowed = OwnedValue::Array(arr);
    }
    drop(windowed);
    assert_eq!(handles(), 1, "every hidden window element was released");

    // Shared DAGs where a trailing non-unique handle releases its refcount
    // and leaves an earlier sibling (or a descendant) as the last owner.
    let mut dag = OwnedValue::Null;
    for _ in 0..4_000 {
        let shared = OwnedValue::array_from(vec![leaf(), dag]);
        dag = OwnedValue::array_from(vec![shared.clone(), shared, leaf()]);
    }
    drop(dag);

    let mut cross = OwnedValue::Null;
    for _ in 0..4_000 {
        let shared = OwnedValue::array_from(vec![leaf(), cross]);
        let child = OwnedValue::array_from(vec![shared.clone()]);
        cross = OwnedValue::array_from(vec![shared, child]);
    }
    drop(cross);
    assert_eq!(handles(), 1, "every shared-DAG leaf was released");

    // Deep chain where each outer object shares its `shadows` side list
    // with the previous object stored inside its own `map` (`outer = prev.clone();
    // outer.insert("k", prev)`). Releasing the shared `shadows` handle up
    // front in `ObjectMapOf::tear_down_cold` ensures `prev` becomes the
    // last owner and tears the chain down iteratively instead of leaving
    // `outer.shadows` unique for recursive field drop glue.
    let build_shared_shadows_chain = |depth: usize| {
        let mut prev = ObjectMap::new();
        prev.insert("s".to_string(), leaf());
        prev.push_occurrence("s".to_string(), OwnedValue::Int(0));
        for _ in 0..depth {
            let mut outer = prev.clone();
            outer.insert("k".to_string(), OwnedValue::Object(prev));
            prev = outer;
        }
        OwnedValue::Object(prev)
    };
    drop(build_shared_shadows_chain(10_000));
    // Also with alternating fresh shadows so `outer.shadows` holds the deep
    // previous object while shared with `prev` inside `outer.map` (hits
    // `ObjectMapOf::tear_down_cold` directly on a root past `drop_depth::LIMIT`).
    let build_nested_shared_shadows = |depth: usize| {
        let mut prev = ObjectMap::new();
        prev.insert("s".to_string(), leaf());
        prev.push_occurrence("s".to_string(), OwnedValue::Int(0));
        for _ in 0..depth {
            let mut next = ObjectMap::new();
            next.insert("s".to_string(), OwnedValue::Object(prev));
            next.push_occurrence("s".to_string(), leaf());
            let mut outer = next.clone();
            outer.insert("k".to_string(), OwnedValue::Object(next));
            prev = outer;
        }
        OwnedValue::Object(prev)
    };
    drop(build_nested_shared_shadows(10_000));
    #[cfg(feature = "std")]
    {
        let held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
        drop(build_nested_shared_shadows(10_000));
        drop(held);
    }
    assert_eq!(handles(), 1, "every shared-shadows-chain leaf was released");
}

/// Intrusive parent links store the parent in the slot just vacated by the
/// popped child without growing storage capacity, and handle every
/// `ObjectMap` combination of unique/shared map and shadows (#8129).
#[test]
fn teardown_step_reuses_vacated_slots_without_reallocating_8129() {
    let leaf = || OwnedValue::array_from(vec![OwnedValue::Int(1)]);

    // Exact-capacity 2-element array: storing `parent` in the vacated slot
    // must not reallocate its block.
    let arr = ArrayVec::from_array([leaf(), leaf()]);
    let cap_before = arr.storage_capacity();
    let mut parent = Some(OwnedValue::array_from(vec![OwnedValue::Int(99)]));
    let mut val = OwnedValue::Array(arr);
    assert!(val.is_nonempty_container());
    assert!(matches!(
        val.teardown_step(&mut parent),
        TeardownStep::Descend(_)
    ));
    assert!(parent.is_none(), "parent link was stored in the array");
    let cap_after = match &val {
        OwnedValue::Array(arr) => arr.storage_capacity(),
        _ => unreachable!(),
    };
    assert_eq!(cap_after, cap_before, "storing parent did not reallocate");
    let popped = val.teardown_pop_parent().expect("stored parent");
    assert_eq!(popped, OwnedValue::array_from(vec![OwnedValue::Int(99)]));
    assert!(matches!(
        val.teardown_step(&mut parent),
        TeardownStep::Tail(_)
    ));

    // Array with only scalars returns `Done`.
    let mut scalars = OwnedValue::array_from(vec![OwnedValue::Int(1), OwnedValue::Null]);
    assert!(matches!(
        scalars.teardown_step(&mut parent),
        TeardownStep::Done
    ));

    // Object with unique shadows (1 unique shadow + trailing Live) and
    // unique map (1 unique entry): with `parent = Some`, the shadow list
    // keeps `parent` and `teardown_pop_parent` pops it and clears shadows;
    // with `parent = None`, shadows are cleared immediately.
    let make_shadowed = || {
        let mut map = ObjectMap::new();
        map.insert("k".to_string(), leaf());
        map.push_occurrence("k".to_string(), leaf());
        OwnedValue::Object(map)
    };
    let mut obj_with_parent = make_shadowed();
    assert!(obj_with_parent.is_nonempty_container());
    let mut p = Some(leaf());
    assert!(matches!(
        obj_with_parent.teardown_step(&mut p),
        TeardownStep::Descend(_)
    ));
    assert!(p.is_none());
    assert!(obj_with_parent.teardown_pop_parent().is_some());
    assert!(matches!(
        obj_with_parent.teardown_step(&mut p),
        TeardownStep::Tail(_)
    ));

    let mut obj_no_parent = make_shadowed();
    let mut none = None;
    assert!(matches!(
        obj_no_parent.teardown_step(&mut none),
        TeardownStep::Descend(_)
    ));
    assert!(matches!(
        obj_no_parent.teardown_step(&mut none),
        TeardownStep::Tail(_)
    ));

    // Object with unique shadows and a *shared* map (`collapse` on a clone
    // releases its shadow handle while keeping the map shared): tail-calls
    // into the shadow and leaves the shared map untouched.
    let mut uniq_shadow_shared_map = ObjectMap::new();
    uniq_shadow_shared_map.insert("k".to_string(), leaf());
    uniq_shadow_shared_map.push_occurrence("k".to_string(), leaf());
    let mut collapsed = uniq_shadow_shared_map.clone();
    collapsed.collapse();
    let mut obj_us_sm = OwnedValue::Object(uniq_shadow_shared_map);
    assert!(matches!(
        obj_us_sm.teardown_step(&mut none),
        TeardownStep::Tail(_)
    ));
    drop(obj_us_sm);
    assert_eq!(collapsed.get("k"), Some(&leaf()));
    drop(collapsed);

    // Object with *shared* shadows and a unique map (`get_mut` on a clone
    // unshares the map while keeping shadows shared): drops the shared
    // shadow handle up front and steps the unique map.
    let mut base = ObjectMap::new();
    base.insert("k".to_string(), leaf());
    base.push_occurrence("k".to_string(), leaf());
    let mut shared_shadow_uniq_map = base.clone();
    *shared_shadow_uniq_map.get_mut("k").expect("k") = leaf();
    let mut obj_ss_um = OwnedValue::Object(shared_shadow_uniq_map);
    assert!(matches!(
        obj_ss_um.teardown_step(&mut none),
        TeardownStep::Tail(_)
    ));
    drop(obj_ss_um);
    drop(base);

    // Object with non-unique shadow + unique map entry: drains shadows and
    // steps into map.
    let mut map2 = ObjectMap::new();
    map2.insert("k".to_string(), OwnedValue::Int(1));
    map2.push_occurrence("k".to_string(), leaf());
    let mut obj2 = OwnedValue::Object(map2);
    assert!(matches!(
        obj2.teardown_step(&mut none),
        TeardownStep::Tail(_)
    ));

    // Object with multiple unique shadows + `parent = Some` (leaves
    // `shadows` non-empty after `teardown_pop_parent`).
    let mut map3 = ObjectMap::new();
    map3.insert("k".to_string(), leaf());
    map3.push_occurrence("k".to_string(), leaf());
    map3.push_occurrence("k".to_string(), OwnedValue::Int(0));
    let mut obj3 = OwnedValue::Object(map3);
    let mut p3 = Some(leaf());
    assert!(matches!(
        obj3.teardown_step(&mut p3),
        TeardownStep::Descend(_)
    ));
    assert!(obj3.teardown_pop_parent().is_some());
    drop(obj3);

    // Object with a scalar shadow *before* a unique shadow (so
    // `pop_trailing_non_unique_shadows` pops `Int(5)` and stops at the
    // earlier unique `leaf()`).
    let mut map4 = ObjectMap::new();
    map4.insert("k".to_string(), leaf());
    map4.push_occurrence("k".to_string(), OwnedValue::Int(5));
    map4.push_occurrence("k".to_string(), leaf());
    map4.push_occurrence("k".to_string(), leaf());
    let mut obj4 = OwnedValue::Object(map4);
    assert!(matches!(
        obj4.teardown_step(&mut none),
        TeardownStep::Descend(_)
    ));
    drop(obj4);

    // Fully shared object returns `Done` / `None`, and unique scalar-only
    // object returns `Done`; `teardown_pop_parent` on a `Live`-topped
    // shadow order returns `None`.
    let mut map5 = ObjectMap::new();
    map5.insert("a".to_string(), OwnedValue::Int(1));
    map5.push_occurrence("a".to_string(), OwnedValue::Int(2));
    let map5_clone = map5.clone();
    let mut shared_obj = OwnedValue::Object(map5);
    assert!(matches!(
        shared_obj.teardown_step(&mut none),
        TeardownStep::Done
    ));
    assert!(shared_obj.teardown_pop_parent().is_none());
    drop(shared_obj);
    let mut live_top = OwnedValue::Object(map5_clone);
    assert!(live_top.teardown_pop_parent().is_none());
    assert!(matches!(
        live_top.teardown_step(&mut none),
        TeardownStep::Done
    ));
    assert!(!OwnedValue::Int(0).is_nonempty_container());

    // Root `ObjectMapOf::tear_down_cold` with both shadows and map entries
    // (unique and scalar) forced past `drop_depth::LIMIT`.
    #[cfg(feature = "std")]
    {
        let held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
        let mut root_map = ObjectMap::new();
        root_map.insert("a".to_string(), leaf());
        root_map.push_occurrence("a".to_string(), OwnedValue::Int(1));
        root_map.push_occurrence("a".to_string(), leaf());
        root_map.insert("b".to_string(), OwnedValue::Int(2));
        root_map.insert("c".to_string(), leaf());
        drop(root_map);
        let root_arr = ArrayVec::from(vec![OwnedValue::Int(1), leaf(), OwnedValue::Null]);
        drop(root_arr);
        drop(held);
    }
}

/// Releasing a container releases each handle it holds exactly once, on
/// every path its `Drop` takes since it releases its own `ManuallyDrop`
/// storage (#5868): a probe held both here and inside the container is
/// unshared again once the container is gone, and still shared while
/// another handle on the container remains.
#[test]
fn every_container_release_releases_its_children_once_5868() {
    fn probe() -> OwnedValue {
        OwnedValue::array_from(vec![OwnedValue::Int(1)])
    }
    fn shared(value: &OwnedValue) -> bool {
        match value {
            OwnedValue::Array(items) => items.is_shared(),
            _ => unreachable!("the probe is an array"),
        }
    }
    let wrap_array = |p: &OwnedValue| OwnedValue::array_from(vec![p.clone(), OwnedValue::Null]);
    let wrap_object = |p: &OwnedValue| {
        let mut map = ObjectMap::new();
        map.insert("k".to_string(), p.clone());
        // The earlier entry of a repeated key holds the probe too.
        map.push_occurrence("k".to_string(), p.clone());
        OwnedValue::Object(map)
    };
    // `q` is a second outside handle, so the count is pinned exactly: a
    // leak leaves `p` shared after `q` goes, and a double release
    // unshares it while `q` is still alive.
    let check = |wrap: &dyn Fn(&OwnedValue) -> OwnedValue| {
        let p = probe();
        let q = p.clone();
        drop(wrap(&p));
        assert!(shared(&p), "a unique container released its children once");
        drop(q);
        assert!(!shared(&p), "a unique container released its children");

        let q = p.clone();
        let first = wrap(&p);
        let second = first.clone();
        drop(first);
        drop(q);
        assert!(shared(&p), "a shared handle only decrements");
        let q = p.clone();
        drop(second);
        assert!(shared(&p), "the last handle released its children once");
        drop(q);
        assert!(!shared(&p), "the last handle released its children");
    };
    check(&wrap_array);
    check(&wrap_object);

    // Past the depth limit the container is torn down iteratively in place
    // and then released, empty.
    #[cfg(feature = "std")]
    {
        let mut held: Vec<_> = core::iter::from_fn(drop_depth::enter).collect();
        check(&wrap_array);
        check(&wrap_object);
        // Innermost level first, so the count unwinds back to zero.
        while let Some(level) = held.pop() {
            drop(level);
        }
        assert_eq!(drop_depth::current(), 0);
    }
    drop(OwnedValue::array());
    drop(OwnedValue::Object(ObjectMap::new()));
}
