use super::*;

/// `Expr::NthExpr` shares its gate arm with `Expr::Limit` and
/// `Builtin::NthStream`, but is never constructed by the parser -- a CLI
/// `nth(n; expr)` always parses through `Builtin::NthStream` (see
/// `install_def_calls_descends_into_nth_expr_1371` in `src/jq/eval.rs`
/// for the same constraint on the evaluator side). Sharing one arm is
/// only correct while all three answer the same way, so the arm is
/// exercised directly here rather than left to whichever alternative the
/// CLI happens to reach: the gate must recurse into `expr` (streamable
/// body streams, computing body doesn't) and must ignore `n` entirely,
/// which is always evaluated as a single control value and never
/// streamed.
#[test]
fn nth_expr_gate_arm_recurses_into_expr_only_1576() {
    let streamable = || Expr::NthExpr {
        n: Box::new(Expr::Identity),
        expr: Box::new(Expr::Iterate),
    };
    assert!(
        can_use_m2_streaming(&streamable()),
        "a streamable body must stream through NthExpr"
    );

    assert!(
        !can_use_m2_streaming(&Expr::NthExpr {
            n: Box::new(Expr::Identity),
            expr: Box::new(Expr::Builtin(Builtin::Length)),
        }),
        "a computing body must keep the DOM path"
    );

    // `n` is never recursed into: a non-streamable `n` alongside a
    // streamable `expr` still streams.
    assert!(
        can_use_m2_streaming(&Expr::NthExpr {
            n: Box::new(Expr::Builtin(Builtin::Length)),
            expr: Box::new(Expr::Iterate),
        }),
        "n is a control value, not part of the streamed shape"
    );

    // The two alternatives sharing this arm must agree with it.
    assert_eq!(
        can_use_m2_streaming(&streamable()),
        can_use_m2_streaming(&Expr::Limit {
            n: Box::new(Expr::Identity),
            expr: Box::new(Expr::Iterate),
        }),
        "Expr::Limit shares NthExpr's arm and must answer the same"
    );
    assert_eq!(
        can_use_m2_streaming(&streamable()),
        can_use_m2_streaming(&Expr::Builtin(Builtin::NthStream(
            Box::new(Expr::Identity),
            Box::new(Expr::Iterate),
        ))),
        "Builtin::NthStream shares NthExpr's arm and must answer the same"
    );
}

/// The arrays [`is_array_of_nodes`] admits: the gate test asserts each streams, and the
/// agreement test that each evaluates to cursors, so the two cannot drift apart.
const ARRAYS_OF_NODES: &[&str] = &[
    "[.]",
    "[.[]]",
    "[.[]?]",
    "[.users]",
    "[.a.b]",
    "[.[0]]",
    "[.users[]]",
    "[.users[] | select(.age > 30)]",
    "[.a.b[] | select(.x) | select(.y)]",
    "[.[][]]",
    "[select(.a)]",
    "([.[]])",
    ".users | [.[]]",
    ".a.b | [.[] | select(.x)]",
    ". | ([.[]])",
    ".missing | [.[]]",
    ".missing | [.[]?]",
    "[.missing]",
    "[.users[] | select(.name)]",
    // #7999: a spelled integer key is a field or an index by the node.
    "[.[0x1]]",
    "[.users[0x0]]",
    "[.a.b[01]]",
    ".users[0x0] | [.[]]",
];

/// #8444: yq streams a slice followed by `.[]` (the slice's element nodes), in both the chain
/// and the pipe spelling and with computed bounds; the slice alone, and a slice whose result
/// `.[]` does not read next, keep the DOM path. jq's gate is unchanged for all of them.
#[test]
fn test_slice_then_iterate_streams_in_yq_only_8444() {
    let parse = |f: &str| {
        succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            false,
        )
        .expect("parses")
        .expr
    };
    for f in [
        ".a[1:][]",
        ".a[1:] | .[]",
        ".a[:-1][] | .b",
        ".[1:] | .[]",
        ".a | .[1:] | .[]",
        ".a[.n:][]",
        ".a | .[1:length] | .[]",
    ] {
        let expr = parse(f);
        assert!(can_use_m2_streaming_yq(&expr), "{f}: {expr:?}");
        assert!(!can_use_m2_streaming(&expr), "{f}: jq's gate is unchanged");
    }
    for f in [
        ".a[1:]",
        ".a[1:] | .b",
        ".a[1:] | length",
        "(.a[1:] | .[]) + 1",
        // `.[]?` is `Optional(Iterate)`, which the fused iterate does not take.
        ".a[1:][]?",
    ] {
        assert!(!can_use_m2_streaming_yq(&parse(f)), "{f}");
    }
}

/// #8515: yq streams a slice an index read follows, as it streams `.a[1]`: the fused read
/// answers the element's node. jq's gate is unchanged, and a stage after the slice that reads
/// no element keeps the DOM path.
#[test]
fn test_slice_then_index_streams_in_yq_only_8515() {
    let parse = |f: &str| {
        succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            false,
        )
        .expect("parses")
        .expr
    };
    for f in [
        ".a[1:] | .[0]",
        ".a[1:][0]",
        ".a | .[1:] | .[0]",
        ".a[1:] | .[-1]",
        ".a[1:] | .[0]?",
        ".a[1:] | .[0].b",
        ".a[1:] | .[1 + 1]",
    ] {
        let expr = parse(f);
        assert!(can_use_m2_streaming_yq(&expr), "{f}: {expr:?}");
        assert!(!can_use_m2_streaming(&expr), "{f}: jq's gate is unchanged");
    }
    // `.[.k]` reads the input for its key, which the fused read declines.
    for f in [
        ".a[1:] | .b",
        ".a[1:] | .[0:1]",
        "(.a[1:] | .[0]) + 1",
        ".a[1:] | .[.k]",
    ] {
        assert!(!can_use_m2_streaming_yq(&parse(f)), "{f}");
    }
}

/// #8444 step 2b: a slice alone is a sequence of the document's nodes in yq, as the whole
/// query only; one a stage reads next, or one inside an expression, is not.
#[test]
fn test_slice_alone_is_a_sequence_of_nodes_8444() {
    let parse = |f: &str| {
        succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            false,
        )
        .expect("parses")
        .expr
    };
    for f in [
        ".a[1:]",
        ".[1:]",
        ".a[:-1]",
        ".a.b[2:3]",
        ".a[$i:]",
        ".a[1:]?",
    ] {
        assert!(is_slice_of_nodes(&parse(f)), "{f}: {:?}", parse(f));
    }
    for f in [
        ".a",
        ".a[1:][]",
        ".a[1:] | .b",
        ".a[1:] | length",
        ".x | .a[1:]",
        "[.a[1:]]",
        ".a[1:], .b",
        ".a[1:][1:]",
        "map(.[1:])",
    ] {
        assert!(!is_slice_of_nodes(&parse(f)), "{f}");
    }
}

/// #3475: yq streams an array whose every element is a node of the document, and keeps every
/// other array on the DOM route. jq's own gate is unchanged: it never sees these shapes.
#[test]
fn test_array_of_nodes_gate_admits_only_provable_nodes_3475() {
    let parse = |f: &str| {
        let program = succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            false,
        )
        .expect("parses");
        program.expr
    };
    for streams in ARRAYS_OF_NODES
        .iter()
        .copied()
        .filter(|f| !f.contains("missing"))
    {
        let expr = parse(streams);
        assert!(is_array_of_nodes(&expr), "{streams} should stream");
        assert!(
            !can_use_m2_streaming(&expr),
            "{streams}: the shared gate (jq's too) stays as it was"
        );
    }
    for stays in [
        // A field or index after a fan-out can be missing: an owned `null` among the nodes.
        "[.[] | .a]",
        "[.users[].name]",
        "[.users[] | select(.a) | .b]",
        "[.users[] | .a | select(.b)]",
        // A stage that computes, a slice, and `,` (not jq's in yq: `[., .]` has one element).
        "[.[] | .a + 1]",
        "[.[] | length]",
        "[.[] | keys]",
        "[.[1:]]",
        "[., .]",
        "[.a, .b]",
        // A generator index answers several nodes.
        ".[0,1] | [.[]]",
        ".[\"a\",\"b\"] | [.[]]",
        "[.[0,1]]",
        // A prefix that is not one node, or an array that feeds a later stage.
        ".[] | [.a]",
        ".[] | [.[]]",
        "sort_by(.id) | [.[]]",
        "reverse | [.[]]",
        "map(.) | [.[]]",
        "[.[]] | .[0]",
        "[.[]] | length",
        "{a: [.[]]}",
    ] {
        assert!(
            !is_array_of_nodes(&parse(stays)),
            "{stays} should keep the DOM route"
        );
    }
    // What already streams is the shared gate's, not this one's.
    assert!(!is_array_of_nodes(&parse(".a | map(.)")));
    assert!(!is_array_of_nodes(&parse(".[]")));
}

/// #3475: the claim [`is_array_of_nodes`] rests on, checked against the evaluator: an admitted
/// shape never answers an owned element, over documents where a key is missing, a value is
/// `null`, a block scalar, an alias or a scalar root.
#[test]
fn array_of_nodes_always_evaluates_to_cursors_3475() {
    use succinctly::jq::eval_generic::{eval_with_cursor_using, GenericResult, LazyElem};
    use succinctly::jq::{OwnedValue, YqSemantics};
    use succinctly::yaml::YamlIndex;
    let shapes = ARRAYS_OF_NODES;
    let docs = [
        "users:\n  - {name: a, age: 31}\n  - {age: 20}\n  - ~\n  - |\n    block\n",
        "a: {b: [{x: 1, y: 2}, {x: 1}, 3, null]}\n",
        "- {a: 1}\n- {b: 2}\n- &n {a: 3}\n- *n\n",
        "42\n",
        "null\n",
        "",
        "{}\n",
        "[]\n",
    ];
    for doc in docs {
        // The empty document has no root to evaluate against.
        let Ok(index) = YamlIndex::build_yq(doc.as_bytes()) else {
            continue;
        };
        let root = index.root(doc.as_bytes());
        let Some(cursor) = root.first_child() else {
            continue;
        };
        for shape in shapes {
            let program = succinctly::jq::parse_program_with_mode_and_extensions(
                shape,
                succinctly::jq::ParserMode::Yq,
                false,
            )
            .expect("parses");
            assert!(is_array_of_nodes(&program.expr), "{shape}");
            match eval_with_cursor_using::<YqSemantics, _>(&program.expr, cursor) {
                GenericResult::LazySeq(seq) => {
                    let items = seq.as_ref().clone().drain_atomic().expect("drains");
                    assert!(
                        items.iter().all(|item| matches!(item, LazyElem::Cursor(_))),
                        "{shape} over {doc:?} holds an owned element"
                    );
                }
                // An empty array has no element to be owned, a lone `null` is a missing path
                // (both routes print it alike), and a failure prints nothing.
                GenericResult::Owned(OwnedValue::Array(items)) => {
                    assert!(
                        items.is_empty() || matches!(&items[..], [OwnedValue::Null]),
                        "{shape} over {doc:?}: {items:?}"
                    );
                }
                GenericResult::Error(_) | GenericResult::None => {}
                _ => panic!("{shape} over {doc:?} did not answer cursors"),
            }
        }
    }
}

/// #2416 phase 2: a path-context pipe the cursor walk takes whole streams
/// through M2 (its outputs are live cursors or small `key`/`path`
/// values), so a float scalar keeps its source spelling (#2419) instead
/// of the DOM path's `1e+19`. A pipe the walk declines, or only takes
/// the head of, stays on the DOM path; so does a bare `key`/`parent`
/// with no pipe, which never reaches the walk at all.
#[test]
fn test_path_context_pipes_stream_when_the_walk_takes_them_whole_2416() {
    let parse = |f: &str| succinctly::jq::parse(f).expect("parses");
    assert!(can_use_m2_streaming(&parse(".outer.big | parent")));
    assert!(can_use_m2_streaming(&parse(".a | key")));
    assert!(can_use_m2_streaming(&parse("(.a, .b) | path")));
    assert!(can_use_m2_streaming(&parse(".a.b | parent(2)")));
    assert!(!can_use_m2_streaming(&parse(".a | key | tostring")));
    assert!(!can_use_m2_streaming(&parse("(.a | parent) | .x + 0")));
    assert!(!can_use_m2_streaming(&parse("[.[] | key]")));
    assert!(!can_use_m2_streaming(&parse("parent")));
    assert!(!can_use_m2_streaming(&parse("key")));
}

/// #1344: `..` and the `recurse` spellings that are the same walk stream
/// their node cursors, so a node prints with its duplicate keys instead of
/// being re-collapsed by the DOM path; a computing stage after it does not.
#[test]
fn recursive_descent_streams_cursors_1344() {
    let parse = |f: &str| succinctly::jq::parse(f).expect("parses");
    assert!(can_use_m2_streaming(&parse("..")));
    assert!(can_use_m2_streaming(&parse(
        ".. | select(tag == \"!!map\")"
    )));
    assert!(can_use_m2_streaming(&parse("recurse")));
    assert!(!can_use_m2_streaming(&parse(".. | length")));
    assert!(!can_use_m2_streaming(&parse("[..]")));
}

/// #4380: `--eval-all` takes the per-document route only for a filter real
/// yq answers the same way in both modes. Each `false` row is one measured
/// against yq v4.53.3 to differ between `ea` and plain evaluation over
/// two documents: `[.]` collects the whole list, `,` runs its left operand
/// over every document before its right, `.a = .b` and `|= . + 1` read the
/// list, and `keys`/`$x`/`select` are builtins or bindings whose list
/// handling this gate does not claim.
#[test]
fn eval_all_per_document_gate_admits_only_navigation_and_literal_writes_4380() {
    let parse = |f: &str| {
        succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            true,
        )
        .expect("parses")
        .expr
    };
    for f in [
        ".",
        ".a",
        ".a.b",
        ".a?",
        "(.a)",
        ".a | .b",
        ".[]",
        ".[0]",
        ".[1:]",
        "..",
        ".a[]",
        ".a[0]",
        ".a = 9",
        ".a = \"s\"",
        ".a = null",
        ".a.b |= 5",
        ".a //= 7",
        ".n += 1",
        ".n -= 1",
        ".[] = 1",
        ".[0] = 5",
        ".l[1:] = 5",
        ".. = 1",
        ".a[].b |= 5",
        "del(.a)",
        "del(.a.b)",
        "del(.[0])",
        // #8105: a step down first, so no match is a document root.
        "del(.a | ..)",
        "del(.?)",
        // #4380: a test of the document's origin in front of the same stages.
        "select(fi == 1)",
        "select(fi == 0) | select(di == 0)",
        "select(filename == \"a.yaml\") | .a",
        "select(di == 0) | .a",
        "select(fi == 0 or fi == 1) | .a.b | .c",
        "select(fi == 1) | .a = 5",
        "select(fi != 0) | select(di == 0) | del(.a)",
        "select(1 < fi)",
        // #4380: explode, entries reshapes, and pure non-indexed `|=` updates.
        "explode(.)",
        "explode(.a)",
        "explode(.a.b)",
        "to_entries",
        ".a | to_entries",
        "to_entries | from_entries",
        ".a | to_entries | from_entries",
        "with_entries(.)",
        "with_entries(.key = \"k_\" + .key)",
        "with_entries(select(.key == \"a\"))",
        ".a |= . + 1",
        ".a |= .b",
        ".l |= . + [9]",
        // #10076: `[]`, and a fold whose loop variable is read at its node.
        ".l |= []",
        ".a |= (. as $x ireduce ([]; . + [$x | to_yaml]))",
        ".a |= (.[] as $x ireduce (\"\"; . + \"\\($x)\" + ($x | tag)))",
        ".a style = \"flow\"",
        ".a line_comment = \"hi\"",
        ".a line_comment |= . + \"-s\"",
        ".a style |= \"double\"",
    ] {
        assert!(eval_all_matches_per_document(&parse(f)), "{f}");
    }
    for f in [
        "[.]",
        ".a, .b",
        "(.a, .b)",
        ".a = .b",
        ".a line_comment = .b",
        ".b tag |= select(. == \"!!str\")",
        ".b line_comment |= .c",
        ".[0] |= . + 1",
        ".[0] style |= \"double\"",
        ".a |= debug",
        ".a |= eval(.e)",
        ".a |= (1, 2)",
        ".a |= (.[] as $x ireduce ([]; . + [(1, 2), ($x | tag)]))",
        ".n += .m",
        ".a //= .b",
        "keys",
        "keys | to_entries",
        "with_entries(debug)",
        "explode(.a, .b)",
        "select(fi == 0) | explode(.)",
        "select(fi == 0) | .a style = \"flow\"",
        "select(fi == 0) | to_entries",
        "select(fi == 0) | .a |= . + 1",
        "length",
        ".a | length",
        "select(.a == 1)",
        "di",
        "file_index",
        ". as $x | $x",
        "$x",
        "{a: .a}",
        ".a + 1",
        "del(.a, .b)",
        "del(.a | length)",
        // #8105: a delete that matches a document root.
        "del(.)",
        "del(..)",
        "select(fi == 1) | del(.)",
        ".a | .b line_comment = \"hi\"",
        // #4380: a test that reads the document, or a stage that is not per document, after one.
        "select(fi == .a)",
        "select(.a == 1) | .b",
        "select(fi == 0) | keys",
        "select(fi == 0) | .a = .b",
        "select(fi == 0), select(fi == 1)",
        ".a | select(fi == 0)",
    ] {
        assert!(!eval_all_matches_per_document(&parse(f)), "{f}");
    }
}

/// #4380: pure copy/update writes admitted for single-document `--eval-all`.
#[test]
fn eval_all_single_doc_write_gate_4380() {
    let parse = |f: &str| {
        succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            true,
        )
        .expect("parses")
        .expr
    };
    #[rustfmt::skip]
    let ok = [
        ".a = .l", ".b = .a", ".a = .l[0]", ".b.c = .a", ".c = .a | .d = .l",
        ".a = .l | del(.b)", "explode(.) | .a = .l", ".a = .l | .a",
        ".a += .b", ".a //= .b", ".[0] |= . + 1", ".a = []",
        ".a = (.b[] as $x ireduce (\"\"; . + ($x | tostring)))",
        ".a line_comment = .b", ".a style = .b", ".a = .l | .a line_comment = \"hi\"",
    ];
    #[rustfmt::skip]
    let no = [
        ".a", "explode(.)", "(.a, .b) = .l", ".a = (7, .a)", ".a = (.l | debug)",
        ".a = $ENV", ".a = eval(.e)", ".a = .l | del(.a, .b)", ".a = .l | del(.)",
        ".a = .l | explode(.a, .b)", ".a = .l | keys", ".a = (.l | .b style = \"flow\")",
        ".a | .b line_comment = \"hi\"", ".a line_comment = (.b | debug)",
    ];
    for f in ok {
        assert!(eval_all_single_doc_write_per_document(&parse(f)), "{f}");
    }
    for f in no {
        assert!(!eval_all_single_doc_write_per_document(&parse(f)), "{f}");
    }
}

/// #4380: pipes of literal writes, deletes and pure updates that answer each document on its own.
#[test]
fn eval_all_write_pipe_gate_4380() {
    let admits = |f: &str| {
        let program = succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            true,
        );
        eval_all_write_pipe_per_document(&program.expect("parses").expr)
    };
    #[rustfmt::skip]
    let ok = [
        ".a = 1 | .b = \"x\"", ".a.b = 1 | del(.c)", "(.a = 1 | .b = 2) | .c", ".a += 1 | .b |= 2",
        "del(.a, .b)", "del(.a, (.b.c, .d[]))", ".a |= . + 1 | .b[0] = 7", ".a[] = 1 | .",
        ".a = 1 | .b.c?", ".a = 1 | (.b | .c)", "select(.k == \"x\") | .a = 1",
        "select(.k) | select(fi == 0) | del(.a)", "select(.k) | .a |= . + 1",
        ".a = 1 | .b style = \"double\"", ".a line_comment = \"q\" | .a = 1 | .b anchor = \"k\"",
        // A navigation by fields in front, `sort_keys`, and `with`, which parses as a pure `|=`.
        ".a | .b = 1", ".a.b? | del(.c) | .d", ".a | sort_keys(.)", "select(.k) | .a | .b = 1",
        "sort_keys(.)", "sort_keys(..)", "sort_keys(.a[]) | .b = 1", "with(.m; .p = 3)",
    ];
    #[rustfmt::skip]
    let no = [
        ".a", "select(.a)", "select(.a) | .b", ". = 1 | .a = 2", ".a = .b | .c = 1", "(.a, .b) = 1",
        ".a[0] | .b = 1", ".a[] | .b = 1", ".a = 1 | .b[]", ".a = 1 | .b[0]", ".a = 1 | length", ".a = 1 | select(.a)",
        // An index step's node is reached once per document of the list.
        "del(.a[0]) | .b = 1", ".a[0] += 1 | .b = 1", ".a[0] |= . + 1 | .b = 1",
        "del(.) | .a = 1", "del(.a, .)", "del(..) | .a = 1", ".a = 1 | explode(.)",
        ".a |= debug | .b = 1", "select(.a | debug) | .b = 1", ".a[1:] = 1 | .b = 1",
        // Metadata: behind a select, before a scalar it styles, or beside a delete or an update.
        "select(.a) | .b line_comment = \"q\"", ".a style = \"double\" | .a = 1",
        "del(.a) | .a line_comment = \"q\"", ".a anchor = \"k\" | .a += 1",
        ".a = 1 | .b tag = \"!!str\"", ".a = 1 | .b head_comment = \"q\"",
        ".a = 1 | .b line_comment = .c", ".a = 1 | .b line_comment |= \"q\"",
        ".a | .b style = \"double\"", "sort_keys(.a[0])", "sort_keys(.) | .a[0] += 1",
        "sort_keys(.) | .a line_comment = \"q\"", "sort_keys(.a[1:])",
    ];
    for f in ok {
        assert!(admits(f), "{f}");
    }
    for f in no {
        assert!(!admits(f), "{f}");
    }
}

/// #8132: a key rename (with pure scalar/key right sides, or piped with static navigation, literal
/// writes or `del`) below a step down answers each document on its own; anything else keeps the
/// owned-value route.
#[test]
fn eval_all_key_rename_gate_8132() {
    let parse = |f: &str| {
        succinctly::jq::parse_program_with_mode_and_extensions(
            f,
            succinctly::jq::ParserMode::Yq,
            true,
        )
        .expect("parses")
        .expr
    };
    for f in [
        "(.m.a | key) = \"q\"",
        "(.m[\"0x1\"] | key) = \"q\"",
        "(.m[0x1] | key) = \"q\"",
        "(.m[] | key) |= \"q\"",
        "(.[] | key) = \"q\"",
        "(.[\"a\"] | key) = \"q\"",
        "(.m[0] | key) = \"q\"",
        "(.m.a? | key) = \"q\"",
        "((.m.a | key) = \"q\")",
        "(.m.a | key) = 1",
        "(.m.a | key) = true",
        "(.m.a | key) = null",
        "(.m.a | key) = 1.50",
        "(.m.a | key) = -1",
        "(.m.a | key) = (\"a\" + \"b\")",
        "(.m.a | key) |= .",
        "(.m.a | key) |= . + \"_new\"",
        "(.m[\"0x1\"] | key) |= . + \"_new\"",
        "(.m[] | key) |= \"pre_\" + .",
        "(.m[] | key) |= . * 2",
        "(.m.a | key) = \"x\" | (.m.b | key) = \"y\"",
        "(.m.a | key) = \"x\" | .m.x = 9",
        "(.m.a | key) = \"x\" | (.m.x) = 9",
        "(.m.a | key) = \"x\" | .m[0x1] = 9",
        "(.m.a | key) = \"x\" | .m.x |= 9",
        "(.m.a | key) = \"x\" | .m.x += 1",
        "(.m.a | key) = \"x\" | del(.m.b)",
        "(.m.a | key) = \"x\" | .m",
        ".m | (.a | key) = \"x\"",
        "(.m.a | key) = \"x\" | . | .m.x = 2",
        "(.m.a | key) = \"x\" | .[0]",
        "(.m | select(.a) | key) = \"q\"",
        "(.m[] | select(. == 1) | key) = \"q\"",
        "(.m[] | select(key == \"a\") | key) |= \"k_\" + .",
        "(.m[] | select(. > 1 and . < 3) | key) = \"q\"",
        "(.m[] | select(. == 1 or . == 2) | key) |= \"k_\" + .",
        "(.m[] | select(. == 1 | not) | key) = \"q\"",
        "(.m[] | select(length == 2) | key) = \"q\"",
        "(.m[] | select(type == \"!!int\") | key) = \"q\"",
        "(.m[] | select(has(\"x\")) | key) = \"q\"",
        "(.m[] | select((.a? + 1) == 2) | key) = \"q\"",
        "(.m[] | select(.[0x1] == 1) | key) = \"q\"",
        "(.m[] | select(.[0] == 1) | key) = \"q\"",
        "(.. | select(key == \"x\") | key) = \"q\"",
        "(.. | select(key == \"x\") | key) = \"q\" | .a.b = 9",
    ] {
        assert!(
            eval_all_key_rename_per_document(&parse(f)),
            "{f}: {:?}",
            parse(f)
        );
    }
    for f in [
        "(.m.a | key) = .",
        "(.m.a | key) = .b",
        "(.m.a | key) = (1 *c 2)",
        "(.m.a | key) |= .b",
        "(.m.a | key) |= upcase",
        "(. | key) = \"q\"",
        "(key) = \"q\"",
        "(.. | key) = \"q\"",
        "(select(.a) | key) = \"q\"",
        "(.m[1:] | key) = \"q\"",
        "(.m[] | select(has(.k)) | key) = \"q\"",
        "(.m[] | select(.[.k] == 1) | key) = \"q\"",
        "(.m[] | select((1 *c 2) == 2) | key) = \"q\"",
        "(.m[] | select(. == ([.] | length)) | key) = \"q\"",
        "(.m[] | select(debug) | key) = \"q\"",
        "(.. | select(key == \"x\") | key) = \"q\" | .a",
        "(.r.k | key) = \"q\" | .s | .q = 2",
        "(.s.k | key) = \"q\" | .r | del(.q)",
        "(.r.k | key) = \"q\" | .s | (.q | key) = \"z\"",
        "(.m.a | key | .) = \"q\"",
        "(.m[.k] | key) = \"q\"",
        "(.m.a | key) = \"x\" | del(.)",
        "(.m.a | key) = \"x\" | del(.m[])",
        "(.m.a | key) = \"x\" | . += 1",
        "(.m.a | key) = \"x\" | .m.x *=c 2",
        "(.m.a | key) = \"x\" | .m[.k] = 1",
        "(.m.a | key) = \"x\" | .m.x = .b",
        "(.m.a | key) = \"x\" | length",
        ".m.a = \"q\"",
        "(.m.a | key)",
    ] {
        assert!(!eval_all_key_rename_per_document(&parse(f)), "{f}");
    }
}
