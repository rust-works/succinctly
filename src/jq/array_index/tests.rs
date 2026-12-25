use super::*;
use crate::jq::document::DocumentValue;
use crate::json::JsonIndex;

fn wide_array(elements: usize) -> String {
    let body: Vec<String> = (0..elements).map(|i| format!("{{\"i\":{i}}}")).collect();
    format!("[{}]", body.join(","))
}

/// Run `check` over the root array of `doc`.
fn with_root_array(doc: &str, check: impl FnOnce(&crate::json::light::JsonElements<'_>)) {
    let index = JsonIndex::build(doc.as_bytes());
    let root = index.root(doc.as_bytes());
    let elements = root.value().as_array().expect("an array document");
    check(&elements);
}

/// What an element read answered, comparable across the walk and the
/// index: the node's id, or `None` past the end.
fn shown<C: DocumentCursor>(c: Option<C>) -> Option<usize> {
    c.map(|c| c.node_id())
}

#[test]
fn index_agrees_with_the_walk_on_every_index_and_past_the_end_4035() {
    let doc = wide_array(130);
    with_root_array(&doc, |elements| {
        let mut index = ElementIndex::build(elements, 0).expect("a well-formed array indexes");
        assert_eq!(Ok(index.len()), elements.len_checked());
        for k in 0..135 {
            assert_eq!(
                index.get(elements, k).map(|e| match e {
                    Element::Found(c) => Some(c.node_id()),
                    Element::Past => None,
                }),
                Some(shown(elements.get_cursor(k))),
                "element {k}"
            );
        }
    });
}

#[test]
fn build_refuses_what_the_walk_raises_on_4035() {
    for doc in ["[1,2,]", "[1,,2]", "[,1,2]", "[1,2,3,tru]", "[,]"] {
        with_root_array(doc, |elements| {
            if elements.len_checked().is_err() {
                assert!(ElementIndex::build(elements, 0).is_none(), "{doc}");
            }
        });
    }
    // At least the trailing comma is one the walk raises on, so the pin
    // above is not vacuous.
    with_root_array("[1,2,]", |elements| {
        assert!(elements.len_checked().is_err());
        assert!(ElementIndex::build(elements, 0).is_none());
    });
}

/// The build is a copy of `len_checked`'s loop, so the module's "cannot
/// change an answer" argument rests on the two agreeing. Pin it over every
/// arrangement of up to four elements (scalar, malformed scalar, empty and
/// string members) with every separator, leading and trailing delimiter
/// the semi-index will accept: an index exists exactly when the walk
/// succeeds, with the walk's length.
#[test]
fn build_succeeds_exactly_when_len_checked_does_4035() {
    let members = ["1", "tru", "[]", "\"a\"", "{\"k\":1}"];
    let mut checked = 0;
    for count in 0..=4usize {
        let mut picks = vec![0usize; count];
        loop {
            let els: Vec<&str> = picks.iter().map(|i| members[*i]).collect();
            for joiner in [",", ",,", " ", ""] {
                for lead in ["", ","] {
                    for trail in ["", ",", ",,", " ,"] {
                        let doc = format!("[{lead}{}{trail}]", els.join(joiner));
                        let index = JsonIndex::build(doc.as_bytes());
                        let root = index.root(doc.as_bytes());
                        let elements = root.value().as_array().expect("an array document");
                        let walked = elements.len_checked();
                        let built = ElementIndex::build(&elements, 0);
                        assert_eq!(
                            built.as_ref().map(ElementIndex::len),
                            walked.as_ref().ok().copied(),
                            "{doc}"
                        );
                        checked += 1;
                    }
                }
            }
            // Advance the odometer.
            let mut at = count;
            loop {
                if at == 0 {
                    break;
                }
                at -= 1;
                picks[at] += 1;
                if picks[at] < members.len() {
                    break;
                }
                picks[at] = 0;
                if at == 0 {
                    at = usize::MAX;
                    break;
                }
            }
            if count == 0 || at == usize::MAX {
                break;
            }
        }
    }
    assert!(checked > 1000, "the sweep covered {checked} documents");
}

/// #8354: an array longer than the cap is indexed by a sample, which
/// holds no more ids than the cap and answers every element read, range
/// and length as the walk does, whatever length the build was told (the
/// right one, none, or a short one, which samples only once the walk
/// passes the cap).
#[test]
fn an_array_longer_than_the_cap_is_sampled_and_agrees_with_the_walk_8354() {
    let n = 103;
    let doc = wide_array(n);
    with_root_array(&doc, |elements| {
        let walked: Vec<_> = (0..n + 2).map(|k| shown(elements.get_cursor(k))).collect();
        for cap in [1, 2, 3, 7, 50, 102, 103, 500] {
            for hint in [n, 0, cap, n / 2] {
                let mut index = ElementIndex::build_within(elements, hint, cap)
                    .expect("a well-formed array indexes");
                assert_eq!(index.len(), n, "cap {cap} hint {hint}");
                assert!(index.held() <= cap, "cap {cap} hint {hint}");
                let sampled = cap < n;
                assert_eq!(index.at.shift() > 0, sampled, "cap {cap} hint {hint}");
                // Ascending, descending and strided, past the end too.
                let order = (0..n + 2).chain((0..n + 2).rev()).chain((0..n).step_by(13));
                for k in order {
                    let found = index.get(elements, k).map(|e| match e {
                        Element::Found(c) => Some(c.node_id()),
                        Element::Past => None,
                    });
                    assert_eq!(found, Some(walked[k]), "cap {cap} hint {hint} element {k}");
                }
                for range in [0..n, 0..1, 5..9, n - 1..n, 17..64, 3..3] {
                    let ids = index
                        .range(elements, range.clone())
                        .map(|cs| cs.iter().map(DocumentCursor::node_id).collect::<Vec<_>>());
                    let expected: Vec<_> =
                        walked[range.clone()].iter().flatten().copied().collect();
                    assert_eq!(ids, Some(expected), "cap {cap} hint {hint} range {range:?}");
                }
                assert!(index.range(elements, 100..n + 1).is_none());
            }
        }
    });
}

/// #4287: the slice's one walk makes `len_checked`'s checks: it raises
/// exactly where that walk does, and otherwise holds what
/// `collect_values()[range]` holds, with a window and without one.
#[test]
fn slice_cursors_raises_exactly_when_len_checked_does_4287() {
    use crate::jq::slice::SliceBounds;
    for doc in [
        "[]",
        "[1]",
        "[1,2,3]",
        "[,]",
        "[,1]",
        "[1,]",
        "[1,,2]",
        "[1 2]",
        "[1,2,",
        "[1,2 ,]",
        "[tru,1]",
        "[[1 2],3]",
        "[1,{\"k\":1},[]]",
    ] {
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let walked = elements.len_checked().map_err(|e| format!("{e:?}"));
        for (start, end) in [
            (None, None),
            (Some(1), Some(2)),
            (Some(0), Some(9)),
            (Some(-1), None),
        ] {
            let bounds = SliceBounds::from_literals(start, end);
            let window = match (start.unwrap_or(0), end) {
                (from, Some(to)) if from >= 0 && to >= 0 => {
                    Some(from as usize..to.max(from) as usize)
                }
                _ => None,
            };
            let sliced = slice_cursors(&elements, window, |len| bounds.resolve(len))
                .map(|(cursors, range)| {
                    cursors[range]
                        .iter()
                        .map(DocumentCursor::value)
                        .collect::<Vec<_>>()
                })
                .map_err(|e| format!("{e:?}"));
            match (&walked, sliced) {
                (Ok(len), Ok(values)) => {
                    let collected = elements.collect_values();
                    assert_eq!(
                        values.len(),
                        bounds.resolve(*len).len(),
                        "{doc} {start:?}:{end:?}"
                    );
                    assert_eq!(
                        format!("{values:?}"),
                        format!("{:?}", &collected[bounds.resolve(collected.len())]),
                        "{doc} {start:?}:{end:?}"
                    );
                }
                // Both raise, the same error; a walk that succeeds where the
                // slice raises (or the reverse) is `Some` against `None`.
                (walk, slice) => assert_eq!(walk.as_ref().err(), slice.err().as_ref(), "{doc}"),
            }
        }
    }
}

#[cfg(feature = "std")]
mod memo_flow {
    use super::*;

    fn lens(doc: &str, times: usize) -> Vec<Result<usize, String>> {
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        (0..times)
            .map(|_| len_checked_memoized(&elements).map_err(|e| format!("{e:?}")))
            .collect()
    }

    #[test]
    fn a_wide_array_builds_on_its_third_length_lookup_4035() {
        let doc = wide_array(WIDE_ELEMENTS * 2);
        let before = memo::work();
        let answers = lens(&doc, 6);
        let (builds, hits) = memo::work();
        assert_eq!(builds - before.0, 1, "one build, not one per lookup");
        assert_eq!(hits - before.1, 4, "every lookup after the building one");
        assert!(answers.iter().all(|a| *a == Ok(WIDE_ELEMENTS * 2)));
    }

    /// #6666: a nested scope can be set aside, so the scope it replaced answers, and put back
    /// intact: the index it built is still there, and the flag every lookup reads follows
    /// each swap (a stale flag would answer from the wrong scope, or never ask).
    #[test]
    fn a_scope_set_aside_keeps_its_index_and_hands_the_replaced_one_back_6666() {
        let outer_doc = wide_array(WIDE_ELEMENTS * 2);
        let outer_index = JsonIndex::build(outer_doc.as_bytes());
        let outer = outer_index.root(outer_doc.as_bytes());
        let inner_doc = wide_array(WIDE_ELEMENTS * 3);
        let inner_index = JsonIndex::build(inner_doc.as_bytes());
        let inner = inner_index.root(inner_doc.as_bytes());
        let outer_elements = outer.value().as_array().expect("an array document");
        let inner_elements = inner.value().as_array().expect("an array document");

        let _outer_scope = memo::enter(outer.document_token());
        for _ in 0..3 {
            assert!(len_checked_memoized(&outer_elements).is_ok());
        }
        let mut inner_scope = memo::enter(inner.document_token());
        for _ in 0..3 {
            assert!(len_checked_memoized(&inner_elements).is_ok());
        }
        // Both indexes are built; only the live scope's answers.
        assert_eq!(memo::len(&inner_elements), Some(WIDE_ELEMENTS * 3));
        assert_eq!(
            memo::len(&outer_elements),
            None,
            "the outer scope is not live"
        );

        inner_scope.swap();
        assert_eq!(memo::len(&outer_elements), Some(WIDE_ELEMENTS * 2));
        assert_eq!(
            memo::len(&inner_elements),
            None,
            "the inner scope is set aside"
        );
        inner_scope.swap();
        let before = memo::work();
        assert_eq!(
            memo::len(&inner_elements),
            Some(WIDE_ELEMENTS * 3),
            "kept, not rebuilt"
        );
        assert_eq!(memo::len(&outer_elements), None);
        assert_eq!(
            memo::work().0,
            before.0,
            "no index was built by the swap back"
        );
        drop(inner_scope);
        assert_eq!(
            memo::len(&outer_elements),
            Some(WIDE_ELEMENTS * 2),
            "restored on drop"
        );
        // A guard that opened nothing (the scope was already open) has nothing to set aside.
        let mut same = memo::enter(outer.document_token());
        same.swap();
        assert_eq!(memo::len(&outer_elements), Some(WIDE_ELEMENTS * 2));
    }

    #[test]
    fn element_reads_use_the_index_but_never_build_one_4035() {
        let doc = wide_array(WIDE_ELEMENTS * 2);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let before = memo::work();
        // One read: length (registers) then the element (walks).
        assert!(len_checked_memoized(&elements).is_ok());
        let walked = shown(elements.get_cursor(7));
        assert_eq!(shown(get_cursor_memoized(&elements, 7)), walked);
        assert_eq!(memo::work(), before, "a single read builds nothing");
        // The second read still walks: an array read twice must not pay
        // for an index it would use once.
        assert!(len_checked_memoized(&elements).is_ok());
        assert_eq!(memo::work(), before, "two reads build nothing");
        // The third builds (length), and the element read after it hits.
        assert!(len_checked_memoized(&elements).is_ok());
        let (builds, hits) = memo::work();
        assert_eq!(builds - before.0, 1);
        for k in [0usize, 7, 255, 256, 1000] {
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k)),
                "element {k}"
            );
        }
        assert!(memo::work().1 - hits >= 5, "the index answered the reads");
    }

    #[test]
    fn a_small_array_is_never_registered_4035() {
        let doc = wide_array(WIDE_ELEMENTS - 1);
        let before = memo::work();
        let answers = lens(&doc, 6);
        assert_eq!(memo::work(), before);
        assert!(answers.iter().all(|a| *a == Ok(WIDE_ELEMENTS - 1)));
    }

    #[test]
    fn an_array_read_once_is_never_indexed_4035() {
        let doc = wide_array(WIDE_ELEMENTS * 4);
        let before = memo::work();
        lens(&doc, 1);
        assert_eq!(memo::work(), before);
    }

    #[test]
    fn a_malformed_array_is_walked_every_time_and_raises_every_time_4035() {
        // Wide, and malformed in each place the walk checks: the walk
        // raises, so the array is never registered (only a walk that
        // succeeded registers one), and it keeps raising what it raised.
        // `build_refuses_what_the_walk_raises_on_4035` pins the build's own
        // checks, which this path never reaches. Scalar elements: the walk
        // checks the delimiters around those.
        let body: Vec<String> = (0..WIDE_ELEMENTS * 2).map(|i| i.to_string()).collect();
        let mid = body.len() / 2;
        let docs = [
            format!("[{},]", body.join(",")),
            format!("[{},,{}]", body[..mid].join(","), body[mid..].join(",")),
            format!("[,{}]", body.join(",")),
        ];
        for doc in docs {
            let before = memo::work();
            let answers = lens(&doc, 5);
            assert_eq!(
                memo::work(),
                before,
                "a malformed array is neither built nor answered"
            );
            assert!(answers.iter().all(Result::is_err), "{answers:?}");
        }
    }

    #[test]
    fn more_wide_arrays_than_slots_stay_correct_and_bounded_4035() {
        // Twenty wide arrays in one scope: more than the four indexes and the
        // sixteen entries the memo keeps, so retirements and the oldest
        // entries falling out both happen. Every answer is the walk's,
        // whichever arrays happen to hold an index.
        let inner = wide_array(WIDE_ELEMENTS + 3);
        let doc = format!("[{}]", vec![inner; 20].join(","));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        assert_eq!(arrays.len(), 20);
        let check = |n: usize, round: usize| {
            let elements = &arrays[n];
            assert_eq!(
                len_checked_memoized(elements).map_err(|e| format!("{e:?}")),
                Ok(WIDE_ELEMENTS + 3),
                "array {n} round {round}"
            );
            assert_eq!(
                shown(get_cursor_memoized(elements, 5)),
                shown(elements.get_cursor(5)),
                "array {n} round {round}"
            );
        };
        let before = memo::work();
        // Six arrays read in turn, five times each: six builds against four
        // slots, so the oldest indexes are retired as the newer are built.
        for n in 0..6 {
            for round in 0..5 {
                check(n, round);
            }
        }
        let (builds, _) = memo::work();
        assert_eq!(builds - before.0, 6, "each array built once");
        // The retired ones are walked for good, and still right.
        for round in 5..8 {
            check(0, round);
            check(1, round);
        }
        assert_eq!(memo::work().0, builds, "a retired array is not rebuilt");
        // Twenty registrations overflow the sixteen entries the memo keeps.
        for n in 6..20 {
            check(n, 0);
        }
        check(0, 9);
        check(19, 9);
    }

    /// #4287: a slice's range read holds what `collect_values()[range]`
    /// holds, for ranges at the head, the tail, the middle, one element
    /// wide and empty, while the array is walked and once it is indexed;
    /// it reads from the index once there is one, and never builds one.
    #[test]
    fn cursors_in_range_agrees_with_the_collected_slice_4287() {
        use crate::jq::eval_generic::to_owned_all;
        use crate::jq::JqSemantics;
        let n = WIDE_ELEMENTS * 2;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let collected = elements.collect_values();
        let owned = |values: &[_]| to_owned_all::<JqSemantics, _>(values).unwrap();
        let ranges = [0..n, 0..1, 0..8, n - 8..n, n - 1..n, 40..48, 5..5, n..n];
        let check = |phase: &str| {
            for range in ranges.clone() {
                assert_eq!(
                    owned(
                        &cursors_in_range(&elements, range.clone())
                            .iter()
                            .map(DocumentCursor::value)
                            .collect::<Vec<_>>()
                    ),
                    owned(&collected[range.clone()]),
                    "{phase}: {range:?}"
                );
            }
        };
        let before = memo::work();
        check("walked");
        assert_eq!(memo::work(), before, "a range read builds nothing");
        // Three length lookups build the index (the length the slice reads).
        for _ in 0..3 {
            assert_eq!(len_checked_memoized(&elements).ok(), Some(n));
        }
        let (builds, hits) = memo::work();
        assert_eq!(builds - before.0, 1);
        check("indexed");
        let (builds_after, hits_after) = memo::work();
        assert_eq!(builds_after, builds, "a range read builds nothing");
        // One hit per non-empty range: the walk is gone.
        let read = ranges.iter().filter(|r| !r.is_empty()).count();
        assert_eq!(hits_after - hits, read, "every range came from the index");
    }

    /// #4287: a range of an array the memo has registered but not indexed,
    /// or of a list it holds no entry for, is walked: the memo answers a
    /// range only from an index, and builds nothing.
    #[test]
    fn a_range_without_an_index_is_walked_and_builds_nothing_4287() {
        use crate::jq::eval_generic::to_owned_all;
        use crate::jq::JqSemantics;
        let n = WIDE_ELEMENTS * 2;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let collected = elements.collect_values();
        let owned = |values: &[_]| to_owned_all::<JqSemantics, _>(values).unwrap();
        let values_of = |cursors: Vec<_>| {
            cursors
                .iter()
                .map(DocumentCursor::value)
                .collect::<Vec<_>>()
        };
        // One length lookup registers the array; it is not yet indexed.
        assert_eq!(len_checked_memoized(&elements).ok(), Some(n));
        let work = memo::work();
        assert_eq!(
            owned(&values_of(cursors_in_range(&elements, 3..9))),
            owned(&collected[3..9])
        );
        // The tail has another head than the registered array.
        let (_, rest) = elements.uncons().expect("a first element");
        assert_eq!(
            owned(&values_of(cursors_in_range(&rest, 0..4))),
            owned(&collected[1..5])
        );
        assert_eq!(memo::work(), work, "neither range built or hit an index");
    }

    /// #4287: a slice's single walk registers a wide array as a length walk
    /// does, so the third slice of one array builds its index and every
    /// later one reads from it; the answers never change.
    #[test]
    fn slices_build_the_index_on_the_third_and_read_from_it_after_4287() {
        use crate::jq::eval_generic::to_owned_all;
        use crate::jq::slice::SliceBounds;
        use crate::jq::JqSemantics;
        let n = WIDE_ELEMENTS * 2;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let collected = elements.collect_values();
        let before = memo::work();
        let mut slices = 0;
        for round in 0..6 {
            for (start, end, window) in [
                (Some(40), Some(48), Some(40..48)),
                (Some(-3), None, None),
                (None, Some(-120), None),
                (Some(5), Some(2), Some(5..5)),
            ] {
                let bounds = SliceBounds::from_literals(start, end);
                let (cursors, range) =
                    slice_cursors(&elements, window, |len| bounds.resolve(len)).unwrap();
                let values: Vec<_> = cursors[range].iter().map(DocumentCursor::value).collect();
                let values = &values[..];
                assert_eq!(
                    to_owned_all::<JqSemantics, _>(values).unwrap(),
                    to_owned_all::<JqSemantics, _>(&collected[bounds.resolve(n)]).unwrap(),
                    "round {round}: {start:?}:{end:?}"
                );
                slices += 1;
                let (builds, _) = memo::work();
                assert_eq!(
                    builds - before.0,
                    usize::from(slices >= 3),
                    "slice {slices}"
                );
            }
        }
        assert!(
            memo::work().1 - before.1 >= 15,
            "the later slices read the index"
        );
    }

    #[test]
    fn a_partly_consumed_list_is_not_answered_from_the_whole_arrays_index_4035() {
        let doc = wide_array(WIDE_ELEMENTS * 2);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        for _ in 0..3 {
            assert!(len_checked_memoized(&elements).is_ok());
        }
        let (_, rest) = elements.uncons().expect("a first element");
        // The tail has one element fewer, whatever the whole array's
        // index says, round after round.
        let walked = rest.len_checked().map_err(|e| format!("{e:?}"));
        for round in 0..4 {
            assert_eq!(
                len_checked_memoized(&rest).map_err(|e| format!("{e:?}")),
                walked,
                "round {round}"
            );
        }
    }

    /// Every element read of `order` over `elements` through the memo, in
    /// one scope, against the walk; returns the elements the prefixes
    /// recorded.
    fn element_loop<E: DocumentElements>(
        elements: &E,
        token: usize,
        order: impl Iterator<Item = usize>,
    ) -> usize {
        let _scope = memo::enter(token);
        let before = recorded();
        for k in order {
            assert_eq!(
                shown(get_cursor_memoized(elements, k)),
                shown(elements.get_cursor(k)),
                "element {k}"
            );
        }
        recorded() - before
    }

    #[test]
    fn an_element_read_loop_walks_each_element_once_in_either_order_4162() {
        let n = 300;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let token = root.document_token();
        // Past the end on both sides of the loop, too.
        let ascending = element_loop(&elements, token, (0..n).chain([n, n + 7]));
        let descending = element_loop(&elements, token, (0..n).rev().chain([n, n + 7]));
        // Ascending: below WIDE_ELEMENTS nothing is registered, the first
        // wide read registers, the second walks, the third records up to
        // itself, and each later read extends by one: every element at
        // most once.
        assert!(ascending > 0 && ascending <= n, "ascending {ascending}");
        // Descending: the first read registers, the second walks, the
        // third records the array up to itself, every later read is a hit,
        // and the reads past the end record the rest on their way there.
        assert_eq!(descending, n, "descending");
    }

    #[test]
    fn a_yaml_sequence_resumes_its_walk_where_it_stopped_4162() {
        // Block items whose value starts on the next line (the list stands
        // at the `-` wrapper, the element is its child), nested and flow
        // sequences, nulls, block scalars and comments: the frontier must
        // rebuild the list the walk left, not the element it resolved to.
        let items = [
            "- a\n",
            "-\n  k: 1\n  j: 2\n",
            "- [1, 2]\n",
            "- - x\n  - y\n",
            "-\n",
            "- |\n  text\n",
            "- # note\n  m: 3\n",
            "- {f: 1}\n",
        ];
        let yaml: String = (0..150).map(|i| items[i % items.len()]).collect();
        let index = crate::yaml::YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
        let root = index.root(yaml.as_bytes());
        let elements = root
            .first_child()
            .expect("document content")
            .value()
            .as_array()
            .expect("a sequence");
        assert_eq!(elements.len(), 150);
        let token = root.document_token();
        let ascending = element_loop(&elements, token, (0..152).chain([3, 99]));
        let descending = element_loop(&elements, token, (0..152).rev());
        let strided = element_loop(&elements, token, (0..150).step_by(7).rev());
        assert!(ascending > 0 && ascending <= 150, "ascending {ascending}");
        assert!(
            descending > 0 && descending <= 150,
            "descending {descending}"
        );
        assert!(strided > 0 && strided <= 150, "strided {strided}");
    }

    #[test]
    fn an_array_read_twice_records_nothing_and_thrice_records_once_4162() {
        let doc = wide_array(WIDE_ELEMENTS * 4);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let k = WIDE_ELEMENTS + 36;
        let (before, work) = (recorded(), memo::work());
        assert_eq!(
            shown(get_cursor_memoized(&elements, k)),
            shown(elements.get_cursor(k))
        );
        assert_eq!((recorded(), memo::work()), (before, work), "read once");
        assert_eq!(
            shown(get_cursor_memoized(&elements, k)),
            shown(elements.get_cursor(k))
        );
        assert_eq!((recorded(), memo::work()), (before, work), "read twice");
        assert_eq!(
            shown(get_cursor_memoized(&elements, k)),
            shown(elements.get_cursor(k))
        );
        assert_eq!(recorded() - before, k + 1, "the third read records");
        assert_eq!(memo::work().0, work.0, "and builds no index");
        // A fourth read inside the prefix walks nothing and is a hit.
        let hits = memo::work().1;
        assert_eq!(
            shown(get_cursor_memoized(&elements, 5)),
            shown(elements.get_cursor(5))
        );
        assert_eq!(recorded() - before, k + 1);
        assert_eq!(memo::work().1 - hits, 1);
    }

    #[test]
    fn a_short_read_of_an_unregistered_array_never_registers_it_4162() {
        let doc = wide_array(WIDE_ELEMENTS * 4);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let (before, work) = (recorded(), memo::work());
        for round in 0..3 {
            for k in 0..WIDE_ELEMENTS {
                assert_eq!(
                    shown(get_cursor_memoized(&elements, k)),
                    shown(elements.get_cursor(k)),
                    "element {k} round {round}"
                );
            }
        }
        assert_eq!((recorded(), memo::work()), (before, work));
    }

    /// The value route reads the length before every element: it must stay
    /// on #4035's rule (build on the third length lookup) and never record.
    #[test]
    fn a_length_lookup_before_each_element_read_never_starts_a_prefix_4162() {
        let doc = wide_array(WIDE_ELEMENTS * 4);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let (before, work) = (recorded(), memo::work());
        for round in 0..6 {
            assert_eq!(
                len_checked_memoized(&elements).map_err(|e| format!("{e:?}")),
                Ok(WIDE_ELEMENTS * 4)
            );
            let k = 200 - round;
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k)),
                "round {round}"
            );
        }
        assert_eq!(recorded(), before, "nothing recorded");
        assert_eq!(
            memo::work().0 - work.0,
            1,
            "built once, on the third lookup"
        );
    }

    #[test]
    fn a_length_lookup_hands_a_prefix_back_to_the_index_4162() {
        let doc = wide_array(WIDE_ELEMENTS * 4);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let work = memo::work();
        for k in [200, 150, 100] {
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k))
            );
        }
        // Three length lookups: the first hands the prefix back, the third
        // builds; every one answers the walk's length.
        for _ in 0..3 {
            assert_eq!(
                len_checked_memoized(&elements).map_err(|e| format!("{e:?}")),
                Ok(WIDE_ELEMENTS * 4)
            );
        }
        assert_eq!(memo::work().0 - work.0, 1);
        let recorded_before = recorded();
        for k in [250, 3, WIDE_ELEMENTS * 4] {
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k))
            );
        }
        assert_eq!(recorded(), recorded_before, "the index answers");
    }

    /// One length lookup ahead of a loop of element reads (`.[-1]`, then
    /// `.[$i]` in a path context) must not leave the loop walking.
    #[test]
    fn an_element_loop_after_one_length_lookup_still_records_4162() {
        let n = WIDE_ELEMENTS * 4;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        assert!(len_checked_memoized(&elements).is_ok());
        let before = recorded();
        for k in (0..n).rev() {
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k)),
                "element {k}"
            );
        }
        // Three walks (two ahead of the one lookup), then the fourth
        // records up to itself and every later read is a hit.
        assert_eq!(recorded() - before, n - 3);
    }

    /// A read far past the end of a prefixed array records to the end of
    /// the array and no further (#8354 dropped the cap that sent a read
    /// past `MAX_INDEXED_ELEMENTS` to the walk: a prefix past the cap
    /// samples), and the prefix then answers every read, near or far.
    #[test]
    fn a_far_read_records_to_the_end_and_the_prefix_answers_after_4162() {
        let n = WIDE_ELEMENTS * 4;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        for _ in 0..3 {
            assert!(get_cursor_memoized(&elements, 100).is_some());
        }
        let before = recorded();
        assert!(get_cursor_memoized(&elements, MAX_INDEXED_ELEMENTS).is_none());
        assert_eq!(recorded() - before, n - 101, "the rest of the array, once");
        let (before, hits) = (recorded(), memo::work().1);
        for k in [100, 50, 0, n - 1] {
            assert_eq!(
                shown(get_cursor_memoized(&elements, k)),
                shown(elements.get_cursor(k))
            );
        }
        assert!(get_cursor_memoized(&elements, MAX_INDEXED_ELEMENTS + 5).is_none());
        assert_eq!(recorded(), before);
        assert_eq!(memo::work().1 - hits, 5, "the prefix answers them all");
    }

    /// Review of #4162: a wide-index read past the end of a short array
    /// proves nothing about its width, so it must not register the array
    /// (which would let the length route index a small array and take a
    /// slot).
    #[test]
    fn a_read_past_the_end_of_a_short_array_never_registers_it_4162() {
        let doc = wide_array(10);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let (before, work) = (recorded(), memo::work());
        for _ in 0..4 {
            assert!(get_cursor_memoized(&elements, WIDE_ELEMENTS + 36).is_none());
            assert_eq!(
                len_checked_memoized(&elements).map_err(|e| format!("{e:?}")),
                Ok(10)
            );
        }
        assert_eq!((recorded(), memo::work()), (before, work));
    }

    /// Review of #4162: a prefix is charged for what it recorded, not for
    /// the index read, so a read far past the end of a short array does
    /// not retire the other arrays' indexes.
    #[test]
    fn a_far_read_past_the_end_retires_no_other_index_4162() {
        let a = wide_array(WIDE_ELEMENTS * 2);
        let b = wide_array(WIDE_ELEMENTS + 3);
        let doc = format!("[{a},{b}]");
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        let builds = memo::work().0;
        for _ in 0..3 {
            assert!(len_checked_memoized(&arrays[0]).is_ok());
        }
        assert_eq!(memo::work().0 - builds, 1, "array a is indexed");
        for _ in 0..3 {
            assert!(get_cursor_memoized(&arrays[1], WIDE_ELEMENTS + 1).is_some());
        }
        assert!(get_cursor_memoized(&arrays[1], MAX_INDEXED_ELEMENTS - 1).is_none());
        // a's index still answers its length: a retired one would walk.
        let hits = memo::work().1;
        assert_eq!(
            len_checked_memoized(&arrays[0]).map_err(|e| format!("{e:?}")),
            Ok(WIDE_ELEMENTS * 2)
        );
        assert_eq!(memo::work().1 - hits, 1);
    }

    #[test]
    fn more_prefixes_than_slots_retire_the_oldest_and_stay_right_4162() {
        let inner = wide_array(WIDE_ELEMENTS + 3);
        let doc = format!("[{}]", vec![inner; 8].join(","));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        let read = |n: usize, k: usize| {
            assert_eq!(
                shown(get_cursor_memoized(&arrays[n], k)),
                shown(arrays[n].get_cursor(k)),
                "array {n} element {k}"
            );
        };
        // Eight prefixes against four slots.
        for n in 0..8 {
            for k in [WIDE_ELEMENTS + 2, WIDE_ELEMENTS, 1] {
                read(n, k);
            }
        }
        // The retired walk for good and record nothing; the newest are
        // still answered from their prefixes.
        let before = recorded();
        for k in [WIDE_ELEMENTS + 1, 0] {
            read(0, k);
            read(1, k);
        }
        assert_eq!(recorded(), before, "a retired prefix is not restarted");
        let hits = memo::work().1;
        read(7, WIDE_ELEMENTS + 1);
        assert_eq!(memo::work().1 - hits, 1);
        // A retired prefix leaves the length route open (review of #4162):
        // three length lookups index the array, as they would have before
        // element reads ever touched it.
        let builds = memo::work().0;
        for _ in 0..3 {
            assert_eq!(
                len_checked_memoized(&arrays[0]).map_err(|e| format!("{e:?}")),
                Ok(WIDE_ELEMENTS + 3)
            );
        }
        assert_eq!(memo::work().0 - builds, 1);
        read(0, WIDE_ELEMENTS + 2);
    }

    /// An exhausted list has no head to look up: an element read of an
    /// empty array, while another array is registered, walks.
    #[test]
    fn an_empty_array_read_walks_while_another_is_registered_4162() {
        let doc = format!("[{},[]]", wide_array(WIDE_ELEMENTS + 3));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        assert!(get_cursor_memoized(&arrays[0], WIDE_ELEMENTS + 1).is_some());
        let (before, work) = (recorded(), memo::work());
        for _ in 0..3 {
            assert!(get_cursor_memoized(&arrays[1], WIDE_ELEMENTS + 1).is_none());
        }
        assert_eq!((recorded(), memo::work()), (before, work));
    }

    /// A list of another document than the open scope's walks, records
    /// nothing, and leaves the scope's own entries answering.
    #[test]
    fn a_read_of_another_document_walks_and_records_nothing_4162() {
        let doc = wide_array(WIDE_ELEMENTS + 3);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let other = JsonIndex::build(doc.as_bytes());
        let other_root = other.root(doc.as_bytes());
        assert_ne!(root.document_token(), other_root.document_token());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let foreign = other_root.value().as_array().expect("an array document");
        let k = WIDE_ELEMENTS + 1;
        assert!(get_cursor_memoized(&elements, k).is_some());
        let (before, work) = (recorded(), memo::work());
        for _ in 0..3 {
            assert_eq!(
                shown(get_cursor_memoized(&foreign, k)),
                shown(foreign.get_cursor(k))
            );
        }
        assert_eq!((recorded(), memo::work()), (before, work));
        // The scope's array still counts its reads: two more start a prefix.
        for _ in 0..2 {
            assert!(get_cursor_memoized(&elements, k).is_some());
        }
        assert_eq!(recorded() - before, k + 1);
    }

    /// With no scope open there is nowhere to register: wide reads walk
    /// every time and never record.
    #[test]
    fn wide_reads_outside_a_scope_walk_and_record_nothing_4162() {
        let doc = wide_array(WIDE_ELEMENTS + 3);
        with_root_array(&doc, |elements| {
            let k = WIDE_ELEMENTS + 1;
            let (before, work) = (recorded(), memo::work());
            for _ in 0..4 {
                assert_eq!(
                    shown(get_cursor_memoized(elements, k)),
                    shown(elements.get_cursor(k))
                );
            }
            assert_eq!((recorded(), memo::work()), (before, work));
        });
    }

    /// An array whose entry was dropped for a newer one keeps its filter
    /// bit: its next wide read probes, finds no entry, and registers it
    /// afresh, so two more reads start its prefix.
    #[test]
    fn an_evicted_array_registers_again_on_its_next_wide_read_4162() {
        let inner = wide_array(WIDE_ELEMENTS + 3);
        let doc = format!("[{}]", vec![inner; 17].join(","));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        let k = WIDE_ELEMENTS + 1;
        for array in &arrays {
            assert!(get_cursor_memoized(array, k).is_some());
        }
        let before = recorded();
        // Two reads of the evicted first array: a fresh entry would have
        // started its prefix on the second.
        for _ in 0..2 {
            assert_eq!(
                shown(get_cursor_memoized(&arrays[0], k)),
                shown(arrays[0].get_cursor(k))
            );
        }
        assert_eq!(recorded(), before, "re-registered, not resumed");
        assert!(get_cursor_memoized(&arrays[0], k).is_some());
        assert_eq!(recorded() - before, k + 1, "the third read records");
    }

    /// The value route's read of element `k` of `elements`: a length
    /// lookup, then the element (what `.[$i]` does).
    fn value_read<E: DocumentElements>(elements: &E, k: usize) -> Option<usize> {
        let len = len_checked_memoized(elements).expect("a well-formed array");
        assert!(k < len);
        shown(get_cursor_memoized(elements, k))
    }

    /// #8354: past the cap, a loop of value-route reads (a length lookup
    /// and an element each, `[.[length - 1 - range(0; length)]]`) walked
    /// the whole array for every read, about n^2 / 2 element steps in all;
    /// a sampled index answers the loop in a few walks of the array, in
    /// any order.
    #[test]
    fn value_reads_past_the_cap_walk_the_array_a_bounded_number_of_times_8354() {
        let _cap = lower_cap(40);
        let n = 1000;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let elements = root.value().as_array().expect("an array document");
        let expected: Vec<_> = (0..n).map(|k| shown(elements.get_cursor(k))).collect();
        let builds = memo::work().0;
        let orders: [(&str, Vec<usize>); 4] = [
            ("descending", (0..n).rev().collect()),
            ("ascending", (0..n).collect()),
            ("strided", (0..n).step_by(7).rev().collect()),
            ("again", (0..n).rev().collect()),
        ];
        for (name, order) in orders {
            let before = walked();
            for k in order {
                assert_eq!(value_read(&elements, k), expected[k], "{name} {k}");
            }
            // The first loop walks the array for its first two lookups,
            // their two element reads and the build; every loop then
            // walks each block of the sample at most once.
            let steps = walked() - before;
            assert!(
                steps <= 6 * n,
                "{name}: {steps} element steps for {n} reads"
            );
        }
        assert_eq!(memo::work().0 - builds, 1, "one index");
    }

    /// #8354: the path route's element reads (no length lookup) past the
    /// cap walked from the array's head each time once the prefix stopped
    /// recording at the cap; a prefix past it samples, so the loop is
    /// linear in either order.
    #[test]
    fn element_reads_past_the_cap_walk_the_array_a_bounded_number_of_times_8354() {
        let _cap = lower_cap(40);
        let n = 1000;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let token = root.document_token();
        for (name, order) in [
            ("descending", (0..n).rev().collect::<Vec<_>>()),
            ("ascending", (0..n).collect()),
            ("strided", (0..n).step_by(7).rev().collect()),
        ] {
            let before = walked();
            element_loop(&elements, token, order.into_iter().chain([n, n + 7]));
            let steps = walked() - before;
            assert!(
                steps <= 6 * n,
                "{name}: {steps} element steps for {n} reads"
            );
        }
    }

    /// #8354: a sample is a list's head id, not its element's, so a YAML
    /// sequence whose items are `-` wrappers resolved to their values reads
    /// the same past the cap as the walk, on both routes.
    #[test]
    fn a_yaml_sequence_past_the_cap_reads_as_the_walk_8354() {
        let _cap = lower_cap(10);
        let items = [
            "- a\n",
            "-\n  k: 1\n  j: 2\n",
            "- [1, 2]\n",
            "- - x\n  - y\n",
            "-\n",
            "- |\n  text\n",
            "- # note\n  m: 3\n",
            "- {f: 1}\n",
        ];
        let n = 150;
        let yaml: String = (0..n).map(|i| items[i % items.len()]).collect();
        let index = crate::yaml::YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
        let root = index.root(yaml.as_bytes());
        let elements = root
            .first_child()
            .expect("document content")
            .value()
            .as_array()
            .expect("a sequence");
        let token = root.document_token();
        element_loop(&elements, token, (0..n + 2).rev());
        element_loop(&elements, token, (0..n + 2).chain([3, 99]));
        element_loop(&elements, token, (0..n).step_by(7).rev());
        let _scope = memo::enter(token);
        let builds = memo::work().0;
        for k in (0..n).rev().chain(0..n).chain((0..n).step_by(11)) {
            assert_eq!(
                value_read(&elements, k),
                shown(elements.get_cursor(k)),
                "{k}"
            );
        }
        assert_eq!(memo::work().0 - builds, 1, "one index");
    }

    /// #8354: an index or prefix past the cap holds no more than the cap's
    /// ids, so the memo's budget still bounds what it keeps.
    #[test]
    fn a_sample_holds_no_more_ids_than_the_cap_8354() {
        let _cap = lower_cap(40);
        let n = 1000;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let mut prefix = ElementPrefix::new(elements.head_id().expect("a head").0);
        for k in 0..n {
            assert!(matches!(prefix.get(&elements, k), Some(Element::Found(_))));
            assert!(prefix.held() <= 40, "{} ids at element {k}", prefix.held());
        }
        assert!(matches!(prefix.get(&elements, n), Some(Element::Past)));
        assert_eq!(prefix.len(), n);
        let index = ElementIndex::build(&elements, n).expect("indexes");
        assert_eq!((index.len(), index.held()), (n, 32));
        assert_eq!(
            Positions::shift_for(MAX_INDEXED_ELEMENTS, MAX_INDEXED_ELEMENTS),
            0
        );
        assert_eq!(
            Positions::shift_for(MAX_INDEXED_ELEMENTS + 1, MAX_INDEXED_ELEMENTS),
            1
        );
        assert_eq!(Positions::shift_for(3_000_000, MAX_INDEXED_ELEMENTS), 1);
        assert_eq!(Positions::shift_for(16_000_000, MAX_INDEXED_ELEMENTS), 3);
    }

    /// Review of #8354: a prefix's last block is partial, and a read
    /// inside it cached only the ids the prefix held then; a read past the
    /// prefix extended the block, and a re-read of a newly recorded element
    /// in it indexed past the cached ids (a panic). Every cap whose stride
    /// leaves the last block partial, and every order of re-reads.
    #[test]
    fn a_partial_block_reread_after_an_extension_reads_as_the_walk_8354() {
        let n = 1000;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let head = elements.head_id().expect("a head").0;
        let reads: [&[usize]; 3] = [
            &[100, 97, 105, 103],
            &[500, 499, 501, 501, 502, 503, 503],
            &[64, 63, 64, 65, 66, 67, 68, 69, 70, 71, 72, 65, 71],
        ];
        for cap in 1..=41 {
            let _cap = lower_cap(cap);
            for order in reads {
                let mut prefix = ElementPrefix::new(head);
                for &k in order {
                    let found = match prefix.get(&elements, k) {
                        Some(Element::Found(c)) => Some(c.node_id()),
                        Some(Element::Past) => None,
                        None => shown(elements.get_cursor(k)),
                    };
                    assert_eq!(
                        found,
                        shown(elements.get_cursor(k)),
                        "cap {cap} {order:?} {k}"
                    );
                }
            }
        }
    }

    /// Review of #8354: a sample is charged the ids it holds, never more
    /// than the cap, and the room it has allocated stays within the cap and
    /// within twice what it holds (plus a first allocation), however the
    /// prefix or the index grew: a sample that kept the room its
    /// every-element ids grew to held twice the cap.
    #[test]
    fn a_sample_is_charged_for_the_memory_it_holds_8354() {
        let n = 5000;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let head = elements.head_id().expect("a head").0;
        for cap in [1, 5, 40, 64, 333, 1000] {
            let _cap = lower_cap(cap);
            let mut prefix = ElementPrefix::new(head);
            for k in (0..n).chain((0..n).rev()) {
                assert!(matches!(prefix.get(&elements, k), Some(Element::Found(_))));
                let at = &prefix.at;
                assert!(
                    at.ids.capacity() <= cap,
                    "cap {cap} k {k}: {}",
                    at.ids.capacity()
                );
                assert!(
                    at.ids.capacity() <= 2 * at.ids.len() + 64,
                    "cap {cap} k {k}: {} for {}",
                    at.ids.capacity(),
                    at.ids.len()
                );
                assert_eq!(prefix.held(), at.ids.len(), "cap {cap} k {k}");
                assert!(prefix.held() <= cap, "cap {cap} k {k}");
                let block = at.sample.as_ref().map_or(0, |s| s.block_ids.capacity());
                assert!(block <= 1 << at.shift(), "cap {cap} k {k}");
            }
            for hint in [0, cap, n] {
                let index = ElementIndex::build_within(&elements, hint, cap).expect("indexes");
                assert!(index.at.ids.capacity() <= cap, "cap {cap} hint {hint}");
                assert_eq!(index.held(), index.at.ids.len(), "cap {cap} hint {hint}");
                assert!(index.held() <= cap, "cap {cap} hint {hint}");
            }
        }
    }

    /// Review of #8354: the block cache against every mutation of a sample
    /// (an extension through `record`, a coarsening, a refill after a read
    /// elsewhere), by pseudo-random reads that wander around the prefix's
    /// frontier, jump back, and run past the end, through the memo and
    /// straight on a prefix and an index, at caps small enough to coarsen
    /// many times.
    #[test]
    fn wandering_reads_of_a_sample_read_as_the_walk_8354() {
        let n = 700;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let head = elements.head_id().expect("a head").0;
        let walked: Vec<_> = (0..n + 5).map(|k| shown(elements.get_cursor(k))).collect();
        for cap in (1..=9).chain([16, 40, 333]) {
            let _cap = lower_cap(cap);
            let mut seed = 0x9E37_79B9_u64 ^ cap as u64;
            let mut next = |m: usize| {
                seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
                (seed >> 33) as usize % m
            };
            let mut prefix = ElementPrefix::new(head);
            let mut built = ElementIndex::build_within(&elements, 0, cap).expect("indexes");
            let mut at = 0usize;
            for step in 0..3000 {
                at = match next(10) {
                    0 => next(n + 5),
                    1..=3 => (at + next(4)).min(n + 4),
                    4..=5 => at.saturating_sub(next(3)),
                    _ => at,
                };
                let want = walked[at];
                let from_prefix = match prefix.get(&elements, at) {
                    Some(Element::Found(c)) => Some(c.node_id()),
                    Some(Element::Past) => None,
                    None => panic!("cap {cap} step {step}: the prefix sent {at} to the walk"),
                };
                assert_eq!(
                    from_prefix, want,
                    "prefix, cap {cap} step {step} element {at}"
                );
                let from_index = match built.get(&elements, at) {
                    Some(Element::Found(c)) => Some(c.node_id()),
                    Some(Element::Past) => None,
                    None => panic!("cap {cap} step {step}: the index sent {at} to the walk"),
                };
                assert_eq!(
                    from_index, want,
                    "index, cap {cap} step {step} element {at}"
                );
                assert!(prefix.at.ids.len() <= cap && built.at.ids.len() <= cap);
            }
        }
    }

    /// Review of #8354: an ascending loop of path-context reads extends the
    /// prefix by one element a read, and reserving room for that one
    /// element each time reallocated the ids on every read (20,000 for
    /// 20,000 reads), which copies on a platform that cannot grow in place.
    /// The ids grow geometrically instead.
    #[test]
    fn an_ascending_prefix_loop_grows_its_ids_geometrically_8354() {
        let n = 20_000;
        let doc = wide_array(n);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let elements = root.value().as_array().expect("an array document");
        let mut prefix = ElementPrefix::new(elements.head_id().expect("a head").0);
        let (mut changes, mut room) = (0, prefix.at.ids.capacity());
        for k in 0..n {
            assert!(matches!(prefix.get(&elements, k), Some(Element::Found(_))));
            if prefix.at.ids.capacity() != room {
                changes += 1;
                room = prefix.at.ids.capacity();
            }
        }
        assert!(changes <= 12, "{changes} reallocations for {n} reads");
    }

    /// Review of #8354: a prefix is charged the ids it holds, not the room
    /// it grew, which reached the whole budget for an array of more than
    /// half the cap and retired every other index for good.
    #[test]
    fn a_prefix_is_charged_what_it_holds_and_retires_no_index_that_fits_8354() {
        let _cap = lower_cap(16_384);
        let a = wide_array(3000);
        let b = wide_array(9000);
        let doc = format!("[{a},{b}]");
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        let builds = memo::work().0;
        for _ in 0..3 {
            assert!(len_checked_memoized(&arrays[0]).is_ok());
        }
        assert_eq!(memo::work().0 - builds, 1, "array a is indexed");
        for _ in 0..3 {
            assert_eq!(
                shown(get_cursor_memoized(&arrays[1], 8999)),
                shown(arrays[1].get_cursor(8999))
            );
        }
        let hits = memo::work().1;
        assert_eq!(
            len_checked_memoized(&arrays[0]).map_err(|e| format!("{e:?}")),
            Ok(3000)
        );
        assert_eq!(memo::work().1 - hits, 1, "a's index still answers");
    }

    /// #8373: two arrays past the cap, read in alternation, coarsen to
    /// share the budget instead of retiring the older one to walk for good.
    /// At `lower_cap(40)`, 2,000 interleaved reads of two 1,000-element
    /// arrays previously walked 1,505,509 steps (vs ~6,000 for one array).
    #[test]
    fn two_arrays_past_the_cap_read_in_alternation_walk_linear_steps_8373() {
        let _cap = lower_cap(40);
        let n = 1000;
        let doc = format!("[{},{}]", wide_array(n), wide_array(n));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        let expected: Vec<Vec<_>> = arrays
            .iter()
            .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
            .collect();

        // Measure one array alone first so we pin both single-array
        // unchanged resolution and two-array linear scaling against it.
        let single_steps = {
            let _scope = memo::enter(root.document_token());
            let before = walked();
            for k in (0..n).rev() {
                assert_eq!(value_read(&arrays[0], k), expected[0][k]);
            }
            assert_eq!(
                memo::budget_state(),
                (1, 32),
                "single array keeps its full shift=5, 32-id resolution"
            );
            walked() - before
        };

        let _scope = memo::enter(root.document_token());
        let builds = memo::work().0;
        for (name, order) in [
            ("descending", (0..n).rev().collect::<Vec<_>>()),
            ("ascending", (0..n).collect()),
            ("strided", (0..n).step_by(7).rev().collect()),
        ] {
            let before = walked();
            for k in order {
                assert_eq!(value_read(&arrays[0], k), expected[0][k], "{name} a[{k}]");
                assert_eq!(value_read(&arrays[1], k), expected[1][k], "{name} b[{k}]");
            }
            let steps = walked() - before;
            assert!(
                steps <= 2 * single_steps + n,
                "{name}: {steps} steps for 2*{n} reads (single={single_steps})"
            );
        }
        assert_eq!(memo::work().0 - builds, 2, "both arrays built once");
        let (active, held) = memo::budget_state();
        assert_eq!(active, 2, "neither array retired");
        assert!(held <= 40, "held {held} exceeds budget 40");

        // Out-of-bounds and slice reads on both coarsened indexes agree
        // with the walk.
        for (i, a) in arrays.iter().enumerate() {
            assert_eq!(get_cursor_memoized(a, n).map(|c| c.node_id()), None);
            let slice: Vec<_> = cursors_in_range(a, 17..45)
                .iter()
                .map(|c| Some(c.node_id()))
                .collect();
            assert_eq!(slice, expected[i][17..45], "slice of array {i}");
        }
    }

    /// #8373: two arrays below the cap whose combined exact indexes exceed
    /// it (like two 1.2M-element arrays at 2^21) coarsen into sampled
    /// indexes instead of retiring the older one. Covers both one-sided
    /// coarsening (600 + 600 at cap 1000) and coarsening an already-built
    /// exact index (900 + 900 at cap 1000, and cap == len at cap 100).
    #[test]
    fn two_arrays_below_cap_summing_over_budget_coarsen_not_retire_8373() {
        for (cap, n) in [(1000, 600), (1000, 900), (100, 100)] {
            let _cap = lower_cap(cap);
            let doc = format!("[{},{}]", wide_array(n), wide_array(n));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let expected: Vec<Vec<_>> = arrays
                .iter()
                .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                .collect();

            let builds = memo::work().0;
            let before = walked();
            for k in (0..n).rev() {
                assert_eq!(
                    value_read(&arrays[0], k),
                    expected[0][k],
                    "cap {cap} n {n} a[{k}]"
                );
                assert_eq!(
                    value_read(&arrays[1], k),
                    expected[1][k],
                    "cap {cap} n {n} b[{k}]"
                );
            }
            let steps = walked() - before;
            assert_eq!(
                memo::work().0 - builds,
                2,
                "cap {cap} n {n}: both built once"
            );
            let (active, held) = memo::budget_state();
            assert_eq!(active, 2, "cap {cap} n {n}: neither retired");
            assert!(held <= cap, "cap {cap} n {n}: held {held} > cap");
            assert!(
                steps <= 16 * n,
                "cap {cap} n {n}: {steps} steps for 2*{n} reads"
            );
        }
    }

    /// #8373: coarsening an exact YAML sequence index from another sequence
    /// in the same document must rebuild the older sequence's `-` wrapper
    /// head ids, not its resolved element ids.
    #[test]
    fn two_yaml_sequences_coarsen_exact_to_sampled_in_alternation_8373() {
        let _cap = lower_cap(200);
        let items = [
            "  - a\n",
            "  -\n    k: 1\n    j: 2\n",
            "  - [1, 2]\n",
            "  - |\n    text\n",
            "  - # note\n    m: 3\n",
        ];
        let n = 180;
        let seq: String = (0..n).map(|i| items[i % items.len()]).collect();
        let yaml = format!("a:\n{seq}b:\n{seq}");
        let index = crate::yaml::YamlIndex::build(yaml.as_bytes()).expect("valid YAML");
        let root = index.root(yaml.as_bytes());
        let map = root
            .first_child()
            .expect("document content")
            .value()
            .as_object()
            .expect("a mapping");
        let a = map.find("a").expect("a").as_array().expect("sequence a");
        let b = map.find("b").expect("b").as_array().expect("sequence b");
        let expected_a: Vec<_> = (0..n).map(|k| shown(a.get_cursor(k))).collect();
        let expected_b: Vec<_> = (0..n).map(|k| shown(b.get_cursor(k))).collect();

        let _scope = memo::enter(root.document_token());
        let builds = memo::work().0;
        for k in (0..n).rev().chain((0..n).step_by(5)) {
            assert_eq!(value_read(&a, k), expected_a[k], "a[{k}]");
            assert_eq!(value_read(&b, k), expected_b[k], "b[{k}]");
        }
        assert_eq!(memo::work().0 - builds, 2);
        let (active, held) = memo::budget_state();
        assert_eq!(active, 2, "both YAML sequences stayed indexed");
        assert!(held <= 200, "held {held} > 200");
    }

    /// #8373: three and four large arrays read in alternation share the
    /// budget (up to the 4-slot limit) without retiring one another.
    #[test]
    fn three_and_four_arrays_past_the_cap_share_budget_in_alternation_8373() {
        let _cap = lower_cap(40);
        let n = 1000;
        for count in [3usize, 4] {
            let doc = format!("[{}]", vec![wide_array(n); count].join(","));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let _scope = memo::enter(root.document_token());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let expected: Vec<Vec<_>> = arrays
                .iter()
                .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                .collect();

            let builds = memo::work().0;
            let before = walked();
            for k in (0..n).rev() {
                for i in 0..count {
                    assert_eq!(
                        value_read(&arrays[i], k),
                        expected[i][k],
                        "{count} arrays: [{i}][{k}]"
                    );
                }
            }
            let steps = walked() - before;
            assert_eq!(memo::work().0 - builds, count);
            let (active, held) = memo::budget_state();
            assert_eq!(active, count, "all {count} arrays stay indexed");
            assert!(held <= 40, "held {held} > 40");
            assert!(
                steps <= count * 8 * n,
                "{count} arrays: {steps} steps for {count}*{n} reads"
            );
        }
    }

    /// #8373: interleaved path-context prefix reads (no length lookups)
    /// across two arrays coarsen to share the budget, both past the cap
    /// and when two exact prefixes together exceed it.
    #[test]
    fn interleaved_prefixes_coarsen_to_share_budget_8373() {
        for (cap, n) in [(40, 1000), (1000, 900)] {
            let _cap = lower_cap(cap);
            let doc = format!("[{},{}]", wide_array(n), wide_array(n));
            let index = JsonIndex::build(doc.as_bytes());
            let root = index.root(doc.as_bytes());
            let outer = root.value().as_array().expect("an array document");
            let arrays: Vec<_> = outer
                .collect_values()
                .iter()
                .map(|v| v.as_array().expect("an inner array"))
                .collect();
            let expected: Vec<Vec<_>> = arrays
                .iter()
                .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
                .collect();

            for (name, order) in [
                ("descending", (0..n).rev().collect::<Vec<_>>()),
                ("ascending", (0..n).collect()),
            ] {
                let _scope = memo::enter(root.document_token());
                let before_walked = walked();
                let before_recorded = recorded();
                for k in order {
                    assert_eq!(
                        shown(get_cursor_memoized(&arrays[0], k)),
                        expected[0][k],
                        "cap {cap} {name} a[{k}]"
                    );
                    assert_eq!(
                        shown(get_cursor_memoized(&arrays[1], k)),
                        expected[1][k],
                        "cap {cap} {name} b[{k}]"
                    );
                }
                let (active, held) = memo::budget_state();
                assert_eq!(active, 2, "cap {cap} {name}: both prefixes stay active");
                assert!(held <= cap, "cap {cap} {name}: held {held} > {cap}");
                let steps = walked() - before_walked;
                let rec = recorded() - before_recorded;
                assert!(steps <= 16 * n, "cap {cap} {name}: {steps} walked steps");
                assert!(rec <= 2 * n, "cap {cap} {name}: {rec} recorded elements");
            }
        }
    }

    /// #8373: when the cap is too small for every active array to hold even
    /// one id (e.g. cap=1 with 2 arrays, or cap=2 with 3 arrays), the memo
    /// coarsens down to 1 id per array first and only then retires the
    /// oldest active entry.
    #[test]
    fn tiny_cap_retires_only_when_every_active_entry_is_at_one_id_8373() {
        let n = 100;
        let doc = format!("[{}]", vec![wide_array(n); 3].join(","));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let outer = root.value().as_array().expect("an array document");
        let arrays: Vec<_> = outer
            .collect_values()
            .iter()
            .map(|v| v.as_array().expect("an inner array"))
            .collect();
        let expected: Vec<Vec<_>> = arrays
            .iter()
            .map(|a| (0..n).map(|k| shown(a.get_cursor(k))).collect())
            .collect();

        // cap = 2: two arrays both fit at 1 id each; a third retires the first.
        {
            let _cap = lower_cap(2);
            let _scope = memo::enter(root.document_token());
            for round in 0..4 {
                assert_eq!(value_read(&arrays[0], round), expected[0][round]);
                assert_eq!(value_read(&arrays[1], round), expected[1][round]);
            }
            assert_eq!(memo::budget_state(), (2, 2), "both fit at 1 id each");
            for (round, &want) in expected[2].iter().enumerate().take(4) {
                assert_eq!(value_read(&arrays[2], round), want);
            }
            assert_eq!(memo::budget_state(), (2, 2), "third retires the first");
            // Retired first array still answers accurately by walking.
            assert_eq!(value_read(&arrays[0], 50), expected[0][50]);
        }

        // cap = 1: two arrays cannot both hold 1 id, so the first retires.
        {
            let _cap = lower_cap(1);
            let _scope = memo::enter(root.document_token());
            for (round, &want) in expected[0].iter().enumerate().take(4) {
                assert_eq!(value_read(&arrays[0], round), want);
            }
            assert_eq!(memo::budget_state(), (1, 1));
            for (round, &want) in expected[1].iter().enumerate().take(4) {
                assert_eq!(value_read(&arrays[1], round), want);
            }
            assert_eq!(memo::budget_state(), (1, 1));
            assert_eq!(value_read(&arrays[0], 50), expected[0][50]);
            assert_eq!(value_read(&arrays[1], 50), expected[1][50]);
        }

        // cap = 1 on the prefix route as well.
        {
            let _cap = lower_cap(1);
            let _scope = memo::enter(root.document_token());
            for k in [80, 75, 70] {
                assert_eq!(shown(get_cursor_memoized(&arrays[0], k)), expected[0][k]);
            }
            assert_eq!(memo::budget_state(), (1, 1));
            for k in [80, 75, 70] {
                assert_eq!(shown(get_cursor_memoized(&arrays[1], k)), expected[1][k]);
            }
            assert_eq!(memo::budget_state(), (1, 1));
            assert_eq!(shown(get_cursor_memoized(&arrays[0], 50)), expected[0][50]);
            assert_eq!(shown(get_cursor_memoized(&arrays[1], 50)), expected[1][50]);
        }
    }
}
