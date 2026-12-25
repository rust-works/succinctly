use super::*;
use crate::json::JsonIndex;

/// What a lookup answered, comparable across the walk and the index: the
/// value node's id, or the error's text.
fn shown<C: DocumentCursor>(r: Result<Option<C>, EvalError>) -> Result<Option<usize>, String> {
    r.map(|c| c.map(|c| c.node_id()))
        .map_err(|e| format!("{e:?}"))
}

fn wide_object(members: usize) -> String {
    let body: Vec<String> = (0..members).map(|i| format!("\"k{i}\":{i}")).collect();
    format!("{{{}}}", body.join(","))
}

/// Run `check` over the root object of `doc`.
fn with_root_object(doc: &str, check: impl FnOnce(&crate::json::light::JsonFields<'_>)) {
    let index = JsonIndex::build(doc.as_bytes());
    let root = index.root(doc.as_bytes());
    let fields = root.value().as_object().expect("an object document");
    check(&fields);
}

/// The index answers what the walk answers, for every name asked.
fn assert_agrees(doc: &str, names: &[&str]) {
    with_root_object(doc, |fields| {
        let index = KeyIndex::build(fields).expect("a well-formed object indexes");
        let head = fields.head_key_cursor().expect("a non-empty object");
        for name in names {
            let walked = shown(fields.find_cursor(name));
            let probed = index
                .lookup(&head, name)
                .map(shown)
                .expect("the index answers");
            assert_eq!(probed, walked, "{name:?} in {doc}");
        }
    });
}

#[test]
fn index_agrees_with_the_walk_on_present_absent_and_repeated_keys_3913() {
    let mut doc = wide_object(200);
    doc.truncate(doc.len() - 1);
    doc.push_str(r#","k5":"again","k5":"and again","":"empty"}"#);
    assert_agrees(
        &doc,
        &["k0", "k5", "k199", "k200", "missing", "", "K5", "k"],
    );
}

#[test]
fn index_agrees_on_escaped_and_non_ascii_keys_3913() {
    // `"ab"` spells `ab`; `é` and a literal `é` are one key; a
    // lone surrogate will not decode and is skipped, as the walk skips it
    // (#1247) without hiding the keys after it.
    let doc = r#"{"ab":1,"é":2,"é":3,"\ud800":4,"after":5,"tab\there":6,"plain":7}"#;
    assert_agrees(
        doc,
        &[
            "ab",
            "a\\u0062",
            "é",
            "after",
            "plain",
            "tab\there",
            "\u{fffd}",
        ],
    );
}

#[test]
fn index_agrees_when_only_a_non_winning_member_has_a_bad_delimiter_3913() {
    // `"b"` follows `1` with no `,`: the walk raises only for a lookup
    // whose winner is `"b"`, never for `"a"` or an absent name, and the
    // index must draw the same line.
    let doc = r#"{"a":1 "b":2,"c":3}"#;
    assert_agrees(doc, &["a", "b", "c", "absent"]);
    let doc = r#"{"a":1,"b" 2,"c":3}"#;
    assert_agrees(doc, &["a", "b", "c", "absent"]);
    let doc = r#"{"a":1,,"b":2,"c":3}"#;
    assert_agrees(doc, &["a", "b", "c", "absent"]);
}

/// Two different keys that share the high half of their hash and the
/// first table slot, found by search (a 35-bit match is ~2^17.5 keys).
fn colliding_keys() -> (String, String) {
    let mut seen = std::collections::HashMap::new();
    for i in 0u32.. {
        let key = format!("c{i}");
        let hash = key_hash(key.as_bytes());
        let signature = (hash >> 32, hash & 7);
        if let Some(other) = seen.insert(signature, key.clone()) {
            return (other, key);
        }
    }
    unreachable!("a collision exists well before u32::MAX keys") // patchcov: coverage tolerate-line reason="unreachable: the search above ends at the first collision, which the birthday bound puts near 2^17 keys"
}

#[test]
fn a_hash_match_is_confirmed_against_the_key_itself_3913() {
    let (a, b) = colliding_keys();
    assert_ne!(a, b);
    // Both land in the 8-slot table's same first slot with the same
    // stored hash, so only comparing the keys tells them apart.
    assert_agrees(&format!("{{\"{a}\":1,\"{b}\":2}}"), &[&a, &b, "absent"]);
    assert_agrees(&format!("{{\"{b}\":1,\"{a}\":2}}"), &[&a, &b, "absent"]);
}

#[test]
fn build_refuses_every_object_the_walk_would_raise_on_3913() {
    for doc in [
        r#"{"a":1,123:2}"#,
        r#"{"a":1,}"#,
        r#"{"a":1,"b"}"#,
        "{invalid}",
        r#"{"a":1,"b":2,}"#,
    ] {
        with_root_object(doc, |fields| {
            assert!(KeyIndex::build(fields).is_none(), "{doc}");
        });
    }
}

#[test]
fn build_refuses_an_object_whose_keys_all_cluster_3913() {
    // Equal keys share a hash, so a run of them is a run of slots: the
    // build is quadratic in the run and a lookup scans all of it.
    let repeated = format!("{{{}}}", vec!["\"a\":1"; 3000].join(","));
    with_root_object(&repeated, |fields| {
        assert!(KeyIndex::build(fields).is_none());
    });
    // A few repeats of many keys is ordinary, and indexes.
    let few: Vec<String> = (0..200)
        .flat_map(|i| (0..3).map(move |j| format!("\"k{i}\":{j}")))
        .collect();
    let few = format!("{{{}}}", few.join(","));
    with_root_object(&few, |fields| {
        assert!(KeyIndex::build(fields).is_some());
    });
    assert_agrees(&few, &["k0", "k100", "k199", "absent"]);
}

#[test]
fn build_refuses_nothing_else_3913() {
    for doc in [r#"{"a":1}"#, r#"{"a":{"b":[1,2,{"c":3}]},"d":null}"#] {
        with_root_object(doc, |fields| {
            assert!(KeyIndex::build(fields).is_some(), "{doc}");
        });
    }
}

#[test]
fn build_refuses_an_object_wider_than_the_cap_3913() {
    let doc = wide_object(5);
    with_root_object(&doc, |fields| {
        assert!(KeyIndex::build_within(fields, 4).is_none());
        assert_eq!(
            KeyIndex::build_within(fields, 5).map(|ix| ix.len()),
            Some(5)
        );
    });
}

#[cfg(feature = "std")]
mod memo_flow {
    use super::*;

    fn lookups(doc: &str, name: &str, times: usize) -> Vec<Result<Option<usize>, String>> {
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let fields = root.value().as_object().expect("an object document");
        (0..times)
            .map(|_| shown(find_cursor_memoized(&fields, name)))
            .collect()
    }

    #[test]
    fn a_wide_object_builds_on_its_second_lookup_3913() {
        let doc = wide_object(WIDE_MEMBERS * 2);
        let before = memo::work();
        let answers = lookups(&doc, "k100", 6);
        let (builds, hits) = memo::work();
        assert_eq!(builds - before.0, 1, "one build, not one per lookup");
        assert_eq!(hits - before.1, 5, "every lookup after the first");
        assert!(answers.iter().all(|a| *a == answers[0]), "{answers:?}");
        assert!(matches!(answers[0], Ok(Some(_))));
    }

    /// #6666: a scope set aside keeps its index and hands the replaced one back; a guard that
    /// opened nothing (the document's scope was already open) has nothing to set aside.
    #[test]
    fn a_scope_set_aside_keeps_its_index_and_hands_the_replaced_one_back_6666() {
        let outer_doc = wide_object(WIDE_MEMBERS * 2);
        let outer_index = JsonIndex::build(outer_doc.as_bytes());
        let outer = outer_index.root(outer_doc.as_bytes());
        let inner_doc = wide_object(WIDE_MEMBERS * 3);
        let inner_index = JsonIndex::build(inner_doc.as_bytes());
        let inner = inner_index.root(inner_doc.as_bytes());
        let outer_fields = outer.value().as_object().expect("an object document");
        let inner_fields = inner.value().as_object().expect("an object document");
        let found = |fields: &_| shown(find_cursor_memoized(fields, "k100"));

        let _outer_scope = memo::enter(outer.document_token());
        let mut same = memo::enter(outer.document_token());
        same.swap();
        same.swap();
        let outer_answer = found(&outer_fields);
        let mut inner_scope = memo::enter(inner.document_token());
        let inner_answer = found(&inner_fields);
        let before = memo::work();
        assert_eq!(found(&inner_fields), inner_answer);
        assert_eq!(
            memo::work().1,
            before.1 + 1,
            "the live scope's index answers"
        );

        inner_scope.swap();
        let before = memo::work();
        assert_eq!(found(&outer_fields), outer_answer);
        assert_eq!(
            memo::work().1,
            before.1 + 1,
            "the replaced scope answers while set aside"
        );
        inner_scope.swap();
        let before = memo::work();
        assert_eq!(found(&inner_fields), inner_answer);
        assert_eq!(memo::work(), (before.0, before.1 + 1), "kept, not rebuilt");
    }

    #[test]
    fn a_small_object_is_never_registered_3913() {
        let doc = wide_object(WIDE_MEMBERS - 1);
        let before = memo::work();
        let answers = lookups(&doc, "k3", 6);
        assert_eq!(memo::work(), before);
        assert!(answers.iter().all(|a| *a == answers[0]));
    }

    #[test]
    fn an_object_looked_up_once_is_never_indexed_3913() {
        let doc = wide_object(WIDE_MEMBERS * 4);
        let before = memo::work();
        lookups(&doc, "k1", 1);
        assert_eq!(memo::work(), before);
    }

    #[test]
    fn a_refused_object_is_walked_every_time_and_built_once_3913() {
        // Wide, and malformed only after the part a lookup of `k1` reads:
        // the build refuses, and the walk keeps raising what it raised.
        let mut doc = wide_object(WIDE_MEMBERS * 2);
        doc.truncate(doc.len() - 1);
        doc.push_str(",}");
        let before = memo::work();
        let answers = lookups(&doc, "k1", 5);
        assert_eq!(
            memo::work(),
            before,
            "a refusal is neither a build nor a hit"
        );
        assert!(answers.iter().all(Result::is_err), "{answers:?}");
    }

    #[test]
    fn a_partly_consumed_list_is_not_answered_from_the_whole_objects_index_3913() {
        let doc = wide_object(WIDE_MEMBERS * 2);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let fields = root.value().as_object().expect("an object document");
        for _ in 0..3 {
            assert!(matches!(find_cursor_memoized(&fields, "k0"), Ok(Some(_))));
        }
        let (_, rest) = fields.uncons().expect("a first member");
        // `k0` is the consumed member: the tail does not hold it.
        // Whatever the walk says of a tail -- `k0` is not in it, and `k1`
        // is the tail's first member, which the walk's own first-member
        // rule then finds preceded by a `,` -- the memo says too, round
        // after round, through its build.
        for name in ["k0", "k1", "k7"] {
            let walked = shown(rest.find_cursor(name));
            for round in 0..4 {
                assert_eq!(
                    shown(find_cursor_memoized(&rest, name)),
                    walked,
                    "{name} round {round}"
                );
            }
        }
    }

    #[test]
    fn a_refused_clustered_object_is_walked_not_built_3913() {
        let doc = format!("{{{}}}", vec!["\"a\":1"; 3000].join(","));
        let before = memo::work();
        let answers = lookups(&doc, "a", 5);
        assert_eq!(memo::work(), before, "refused: neither a build nor a hit");
        assert!(answers.iter().all(|a| *a == answers[0]));
        assert!(matches!(answers[0], Ok(Some(_))));
    }

    #[test]
    fn more_wide_objects_than_indexes_do_not_rebuild_on_every_round_3913() {
        // Six wide objects read in a cycle, with room for four indexes:
        // an evicted object goes back to the walk and is not rebuilt each
        // time round (a build costs more than the walk), so the builds
        // are bounded by the objects, not by the lookups.
        let objects = 6;
        let members = WIDE_MEMBERS * 2;
        let doc = format!(
            "{{{}}}",
            (0..objects)
                .map(|o| {
                    let inner: Vec<String> =
                        (0..members).map(|i| format!("\"k{i}\":{o}")).collect();
                    format!("\"o{o}\":{{{}}}", inner.join(","))
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let top = root.value().as_object().expect("an object document");
        let inner: Vec<_> = (0..objects)
            .map(|o| {
                let c = top.find_cursor(&format!("o{o}")).unwrap().expect("member");
                c.value().as_object().expect("an object")
            })
            .collect();
        let before = memo::work();
        for round in 0..8 {
            for (o, fields) in inner.iter().enumerate() {
                let want = shown(fields.find_cursor("k7"));
                assert_eq!(
                    shown(find_cursor_memoized(fields, "k7")),
                    want,
                    "object {o} round {round}"
                );
            }
        }
        let builds = memo::work().0 - before.0;
        // Each object is built once at most, however many rounds.
        assert!(
            builds <= objects,
            "{builds} builds over {objects} objects x 8 rounds"
        );
    }

    #[test]
    fn more_wide_objects_than_the_memo_remembers_still_answer_alike_3913() {
        // One more wide object than the memo has entries for: the oldest
        // entry is forgotten to make room, and every object still answers
        // as its walk does.
        let objects = 17;
        let members = WIDE_MEMBERS * 2;
        let doc = format!(
            "{{{}}}",
            (0..objects)
                .map(|o| {
                    let inner: Vec<String> =
                        (0..members).map(|i| format!("\"k{i}\":{o}")).collect();
                    format!("\"o{o}\":{{{}}}", inner.join(","))
                })
                .collect::<Vec<_>>()
                .join(",")
        );
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let top = root.value().as_object().expect("an object document");
        for o in 0..objects {
            let c = top.find_cursor(&format!("o{o}")).unwrap().expect("member");
            let fields = c.value().as_object().expect("an object");
            let want = shown(fields.find_cursor("k7"));
            for _ in 0..3 {
                assert_eq!(shown(find_cursor_memoized(&fields, "k7")), want, "{o}");
            }
        }
    }

    /// The first document's mapping of `yaml`, run through `check` inside a memo scope.
    fn with_yaml_mapping<R>(
        yaml: &str,
        check: impl FnOnce(&crate::yaml::YamlFields<'_, Vec<u64>>) -> R,
    ) -> R {
        use crate::yaml::{YamlIndex, YamlValue};

        let index = YamlIndex::build(yaml.as_bytes()).unwrap();
        let root = index.root(yaml.as_bytes());
        let YamlValue::Sequence(docs) = root.value() else {
            panic!("a YAML root is a sequence of documents"); // patchcov: coverage tolerate-line reason="unreachable: YamlIndex::build always wraps parsed documents in a virtual root Sequence (#798)"
        };
        let Some(YamlValue::Mapping(fields)) = docs.into_iter().next() else {
            panic!("expected a mapping document"); // patchcov: coverage tolerate-line reason="unreachable: the documents built by these tests are block mappings (#4003)"
        };
        let _scope = memo::enter(root.document_token());
        check(&fields)
    }

    fn yaml_mapping(members: usize, extra: &str) -> String {
        let mut yaml: String = (0..members).map(|i| format!("k{i}: {i}\n")).collect();
        yaml.push_str(extra);
        yaml
    }

    /// What the walk answers, as the position of the value's key's text, for comparing with
    /// the memo's answer.
    fn shown_yaml(
        found: Result<Option<crate::yaml::YamlCursor<'_, Vec<u64>>>, EvalError>,
    ) -> String {
        match found {
            Ok(Some(cursor)) => format!("{:?}", cursor.text_position()),
            Ok(None) => "none".to_string(),
            Err(e) => format!("error: {e}"),
        }
    }

    /// #4003: a YAML mapping of plain string keys is indexed on its second wide lookup, and
    /// every answer is the walk's, duplicates included (the last wins).
    #[test]
    fn a_wide_yaml_mapping_is_indexed_and_answers_as_the_walk_does_4003() {
        let yaml = yaml_mapping(
            WIDE_MEMBERS * 2,
            "k3: again\n\"k5\": quoted\n'': empty\n7: seven\n~: tilde\n",
        );
        with_yaml_mapping(&yaml, |fields| {
            assert!(fields.head_key_cursor().is_some());
            let before = memo::work();
            for name in ["k0", "k3", "k5", "k127", "", "7", "~", "nope", "k3", "k5"] {
                let walked = shown_yaml(DocumentFields::find_cursor(fields, name));
                for round in 0..4 {
                    assert_eq!(
                        shown_yaml(find_cursor_memoized(fields, name)),
                        walked,
                        "{name:?} round {round}"
                    );
                }
            }
            let (builds, hits) = memo::work();
            assert_eq!(builds, before.0 + 1, "built once");
            assert!(hits > before.1, "and answered from the index");
        });
    }

    /// #4003: a key the walk does not match by its text keeps the walk: an alias, a collection
    /// (which the walk matches to `""` only).
    #[test]
    fn a_yaml_mapping_with_a_key_the_walk_matches_differently_is_not_indexed_4003() {
        for extra in [
            "&a anchored: 1\n*a : via alias\n",
            "? [a, b]\n: collection\n",
            "? {x: 1}\n: map key\n",
        ] {
            let yaml = yaml_mapping(WIDE_MEMBERS * 2, extra);
            with_yaml_mapping(&yaml, |fields| {
                let before = memo::work();
                for name in ["k0", "anchored", "", "nope"] {
                    let walked = shown_yaml(DocumentFields::find_cursor(fields, name));
                    for round in 0..4 {
                        assert_eq!(
                            shown_yaml(find_cursor_memoized(fields, name)),
                            walked,
                            "{extra:?} {name:?} round {round}"
                        );
                    }
                }
                assert_eq!(memo::work(), before, "{extra:?}: neither a build nor a hit");
            });
        }
    }

    /// #4003: a mapping with a merge key holds entries no member spells; it has no head and
    /// is never indexed.
    #[test]
    fn a_merge_resolved_yaml_mapping_is_not_indexed_4003() {
        let yaml = format!(
            "base: &b {{m1: 1}}\n{}<<: *b\n",
            (0..WIDE_MEMBERS * 2)
                .map(|i| format!("k{i}: {i}\n"))
                .collect::<String>()
        );
        with_yaml_mapping(&yaml, |fields| {
            assert!(fields.head_key_cursor().is_none());
            let before = memo::work();
            for _ in 0..4 {
                assert!(matches!(find_cursor_memoized(fields, "m1"), Ok(Some(_))));
                assert!(matches!(find_cursor_memoized(fields, "k9"), Ok(Some(_))));
            }
            assert_eq!(memo::work(), before);
        });
    }

    #[test]
    fn a_lookup_outside_any_scope_walks_3913() {
        let doc = wide_object(WIDE_MEMBERS * 2);
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let fields = root.value().as_object().expect("an object document");
        let before = memo::work();
        for _ in 0..4 {
            assert!(matches!(find_cursor_memoized(&fields, "k9"), Ok(Some(_))));
        }
        assert_eq!(memo::work(), before);
    }

    #[test]
    fn another_documents_cursors_are_never_answered_from_this_ones_index_3913() {
        let doc = wide_object(WIDE_MEMBERS * 2);
        let other_doc = wide_object(WIDE_MEMBERS * 2).replace("\"k9\"", "\"zz\"");
        let index = JsonIndex::build(doc.as_bytes());
        let other_index = JsonIndex::build(other_doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let other_root = other_index.root(other_doc.as_bytes());
        let _scope = memo::enter(root.document_token());
        let fields = root.value().as_object().expect("an object document");
        let other = other_root.value().as_object().expect("an object document");
        for _ in 0..3 {
            assert!(matches!(find_cursor_memoized(&fields, "k9"), Ok(Some(_))));
        }
        // Same shape, same node ids, different document and different keys.
        for _ in 0..3 {
            assert!(matches!(find_cursor_memoized(&other, "k9"), Ok(None)));
            assert!(matches!(find_cursor_memoized(&other, "zz"), Ok(Some(_))));
        }
    }

    #[test]
    fn bloom_rejects_small_objects_and_in_place_mru_rotates_and_evicts() {
        // Mix wide indexed objects, wide refused (clustered) objects, and small objects
        // in one document to exercise bloom rejects, MRU in-place hits, non-MRU rotations,
        // and bloom recomputation when entries evict past `ENTRIES`.
        let mut entries_json = Vec::new();
        for i in 0..18 {
            let mut members = Vec::with_capacity(WIDE_MEMBERS * 2);
            for k in 0..(WIDE_MEMBERS * 2) {
                members.push(format!("\"k{k}\":{}", i * 1000 + k));
            }
            entries_json.push(format!("{{{}}}", members.join(",")));
        }
        // One clustered object (all identical keys) -> Refused.
        let clustered = format!(
            "{{{}}}",
            (0..WIDE_MEMBERS * 2)
                .map(|i| format!("\"dup\":{i}"))
                .collect::<Vec<_>>()
                .join(",")
        );
        entries_json.push(clustered);
        // Small objects that must miss the Bloom filter once the memo is armed.
        for i in 0..8 {
            entries_json.push(format!("{{\"s\":{i},\"t\":{}}}", i + 1));
        }
        let doc = format!("[{}]", entries_json.join(","));
        let index = JsonIndex::build(doc.as_bytes());
        let root = index.root(doc.as_bytes());
        let _scope = memo::enter(root.document_token());

        let elems: Vec<_> = match root.value() {
            crate::json::light::StandardJson::Array(mut a) => {
                let mut out = Vec::new();
                while let Some((v, next)) = a.uncons() {
                    out.push(v.as_object().expect("object element"));
                    a = next;
                }
                out
            }
            _ => panic!("expected array"),
        };

        // Build indexes for objects 0 and 1, then ping-pong (non-MRU rotate) and repeat (MRU in-place).
        for _ in 0..3 {
            assert!(matches!(
                find_cursor_memoized(&elems[0], "k10"),
                Ok(Some(_))
            ));
            assert!(matches!(
                find_cursor_memoized(&elems[1], "k11"),
                Ok(Some(_))
            ));
        }
        // Repeated MRU hit on elems[1], then non-MRU hit on elems[0], plus `has` (`answer_has`).
        assert!(matches!(
            find_cursor_memoized(&elems[1], "k12"),
            Ok(Some(_))
        ));
        assert!(matches!(
            find_cursor_memoized(&elems[0], "k13"),
            Ok(Some(_))
        ));
        assert!(contains_memoized(&elems[0], "k13").unwrap());
        assert!(!contains_memoized(&elems[1], "missing").unwrap());

        // Register and hit the refused clustered object (MRU + non-MRU after rotating away).
        for _ in 0..3 {
            assert!(matches!(
                find_cursor_memoized(&elems[18], "dup"),
                Ok(Some(_))
            ));
        }
        assert!(matches!(
            find_cursor_memoized(&elems[0], "k14"),
            Ok(Some(_))
        ));
        assert!(matches!(
            find_cursor_memoized(&elems[18], "dup"),
            Ok(Some(_))
        ));

        // Small objects read while memo is armed (exercises bloom reject path).
        for small in &elems[19..] {
            assert!(matches!(find_cursor_memoized(small, "s"), Ok(Some(_))));
            assert!(contains_memoized(small, "t").unwrap());
        }

        // Register > ENTRIES (16) wide objects to trigger eviction and bloom recomputation.
        for obj in &elems[2..18] {
            assert!(matches!(find_cursor_memoized(obj, "k9"), Ok(Some(_))));
        }
        // Previously evicted object 0 still answers accurately via walk/re-registration.
        assert!(matches!(
            find_cursor_memoized(&elems[0], "k10"),
            Ok(Some(_))
        ));
    }
}
