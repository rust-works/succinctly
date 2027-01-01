/// What yq mode parses `.name` to: a plain [`Expr::Field`], or for a `*`/`?`
/// pattern the index over its matching keys (#3374).
fn yq_field(name: &str) -> Expr {
    if Expr::is_yq_key_pattern(name) {
        Expr::index_by(Expr::Identity, Expr::yq_wildcard_keys(name))
    } else {
        Expr::Field(name.into())
    }
}
use super::*;

/// #8438: a computed-bound slice followed by more stages parses to the flat pipe its spelled-out
/// form does ([`push_pipe_stage`]). With no stage after it, the chain stays as it was built.
#[test]
fn a_computed_bound_slice_is_spliced_into_its_pipe_8438() {
    let yq = |src: &str| parse_with_mode(src, ParserMode::Yq).expect(src);
    for (chained, flat) in [
        (
            ".k as $i | .a[$i:] | length",
            ".k as $i | .a | .[$i:] | length",
        ),
        (
            ".a[(1 + 0 * length):] | length",
            ".a | .[(1 + 0 * length):] | length",
        ),
        (".a[.k:]? | length", ".a | .[.k:]? | length"),
        (
            ".a[:(length - 1)].c | length",
            ".a | .[:(length - 1)] | .c | length",
        ),
        (
            ".k as $i | length | .a[$i:]",
            ".k as $i | length | .a | .[$i:]",
        ),
        (
            ".k as $i | .a[$i:][.j:] | length",
            ".k as $i | .a | .[$i:] | .[.j:] | length",
        ),
    ] {
        assert_eq!(yq(chained), yq(flat), "{chained}");
    }
    // Alone, and in jq mode, nothing is spliced.
    assert!(matches!(yq(".a[.k:]"), Expr::Pipe(stages) if stages.len() == 2));
    let jq = parse_with_mode(".a[.k:] | length", ParserMode::Jq).expect("jq");
    assert!(matches!(&jq, Expr::Pipe(stages) if stages.len() == 2
            && matches!(&stages[0], Expr::SliceExpr { target, .. } if **target == Expr::Field("a".into()))));
}

/// #8100: [`is_yq_map_over_the_list`] reads back exactly the shape the list-walk rewrite of a
/// `map` builds, and no plain `map`.
#[test]
fn a_map_over_the_list_is_read_back_8100() {
    let read_back = |src: &str| {
        let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
        let Expr::Pipe(stages) = expr else {
            return false;
        };
        stages
            .windows(2)
            .any(|pair| is_yq_map_over_the_list(&pair[0], &pair[1]))
    };
    for src in [
        "map(1, 2)",
        "map(env(X))",
        "map({})",
        "map(select(. > 1) | \"x\")",
        "map(select(. > 1) | (strenv(X) + \"a\"))",
    ] {
        assert!(read_back(src), "{src}");
    }
    for src in [
        "map(.)",
        "map(. + 1)",
        "map(select(. > 1))",
        "[.[] | (1, 2)] | map(.)",
    ] {
        assert!(!read_back(src), "{src}");
    }
    // The `if` alone, or one whose condition or branches differ, is not it.
    let rewritten = parse_with_mode("map(1, 2)", ParserMode::Yq).unwrap();
    let Expr::Pipe(stages) = rewritten else {
        panic!("a pipe");
    };
    let (head, last) = (&stages[0], &stages[1]);
    assert!(!is_yq_map_over_the_list(head, head));
    assert!(!is_yq_map_over_the_list(last, last));
    let Expr::If {
        cond, then_branch, ..
    } = head.clone()
    else {
        panic!("an if");
    };
    let other_else = Expr::If {
        cond: cond.clone(),
        then_branch: then_branch.clone(),
        else_branch: Box::new(Expr::Literal(Literal::Null)),
    };
    assert!(!is_yq_map_over_the_list(&other_else, last));
    let other_then = Expr::If {
        cond: cond.clone(),
        then_branch: Box::new(Expr::Identity),
        else_branch: Box::new(Expr::Identity),
    };
    assert!(!is_yq_map_over_the_list(&other_then, last));
    let other_cond = Expr::If {
        cond: Box::new(Expr::Literal(Literal::Bool(true))),
        then_branch,
        else_branch: Box::new(Expr::Identity),
    };
    assert!(!is_yq_map_over_the_list(&other_cond, last));
    let other_map = Expr::Builtin(Builtin::Map(Box::new(Expr::Literal(Literal::Null))));
    assert!(!is_yq_map_over_the_list(head, &other_map));
}

/// #8491: explicit pipes and `map(...)` in yq mode bind a computed index key to the fan-out's
/// first node, keep single-output prefixes and static/no-input keys untouched (zero overhead),
/// stop at per-candidate operators (`=`, `select`, `+`), and leave jq mode untouched.
#[test]
fn yq_explicit_pipe_and_map_computed_keys_8491() {
    let has_key_ctx = |expr: &Expr| {
        any_subexpr(
            expr,
            &mut |e| matches!(e, Expr::As { var, .. } if var.starts_with(YQ_KEY_CONTEXT_PREFIX)),
        )
    };
    let is_list_map = |src: &str| {
        let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
        let Expr::Pipe(stages) = expr else {
            return false;
        };
        stages
            .windows(2)
            .any(|pair| is_yq_map_over_the_list(&pair[0], &pair[1]))
    };

    // Fan-out pipes and `map(...)` with a list-receiving computed key get a `%key context` bind.
    for src in [
        ".l[] | .a[.i]",
        ".l[] | . | .a[.i]",
        ".l[] | .a[.i] |= . + 10",
        ".l[] | del(.a[.i])",
        "(.l[] | .a[.i]) = 9",
        ".[] | .l[].a[.i]",
        "(.x, .y) | .l[].a[.i]",
        ".l | map(.a[.i])",
        ".l | map(.a[.i] |= . + 10)",
        ".l | map(del(.a[.i]))",
        "map(.l[].a[.i])",
        ".l[] | .a[.i] style = \"single\"",
        ".l | map(.a[.i] style = \"single\")",
        ".l[] | (.a[.i] | key) |= \"z\"",
        ".l | map((.a[.i] | key) |= \"z\")",
        "(.l[] | .a[.i] | key) = \"z\"",
        ".l[] | .x* | .a[.i]",
        ".* | .a[.i]",
        ".[] | (.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
        "map(.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
    ] {
        let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
        assert!(
            has_key_ctx(&expr),
            "expected first-node key binding for {src}"
        );
    }

    // `map` with a list-receiving computed key uses the `is_yq_map_over_the_list` shape so the
    // CLI preserves the mapped collection's style.
    for src in [
        "map(.a[.i])",
        "map(.a[.i] |= . + 10)",
        "map(del(.a[.i]))",
        "map(.l[].a[.i])",
        "map(.a[.i] style = \"single\")",
        "map((.a[.i] | key) |= \"z\")",
    ] {
        assert!(is_list_map(src), "expected list-map rewrite for {src}");
    }

    // Single-output left sides, static/no-input keys, wildcard field steps, wrapped
    // once-stages, and per-candidate operators stay untouched with zero overhead.
    for src in [
        ".x | .a[.i]",
        ".l[] | .a[0]",
        ".l[] | .a[$k]",
        ".l[] | .a[.i] = 9",
        ".l[] | (.a[.i] | key) = \"z\"",
        ".l[] | (.a[.i] + 10)",
        ".l[] | select(.a[.i] == 2)",
        ".l[] | .x*",
        ".l[] | del(.x*)",
        ".l[] | .x* |= . + 1",
        ".l | map(.x*)",
        ".l | map(.a[0])",
        ".l | map(.a[$k])",
        ".l | map(.a[.i] = 9)",
        ".l | map((.a[.i] | key) = \"z\")",
        ".l | map(.a[.i] + 10)",
        ".l | map(select(.a[.i] == 2))",
        ".l[] | (. | $v) | .a[.i]",
        ".l[] | with_dtf(\"2006\"; . | $v) | .a[.i]",
        ".l[] | (. | env(V)) | .a[.i]",
        ".l[] | with_dtf(\"2006\"; . | env(V)) | .a[.i]",
        ".l[1:] | .[] | select(key == 1) | .[key]",
        ".l[1:] | .[] | select(key == 1) | .[(path | length) - 1]",
        ".l[1:] | .[] | select(key == 1) | .[(parent | length) - 1]",
        ".l | map(.[key])",
    ] {
        let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
        assert!(
            !has_key_ctx(&expr),
            "unexpected first-node key binding for {src}"
        );
    }

    // Dotless bracket sentinels (`[1][0]`, `(1)[0]`, #8053) survive fan-out pipes and `map`.
    for src in [
        "[(1,2) | select(false) | [1][0]]",
        ".b | map(select(key == \"zz\") | (1)[0] | 3)",
        ".l[] | ((1)[0], .a[.i])",
    ] {
        let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
        assert!(
            any_subexpr(&expr, &mut |e| e.yq_dotless_bracket().is_some()),
            "expected dotless bracket sentinel preserved for {src}"
        );
    }

    // Outer fan-out hoists all inner `%key context` bindings out of `stages[0]` so no
    // `%key context` binding remains trapped inside a `FirstExpr`.
    for src in [
        ".[] | (.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
        "map(.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
    ] {
        let expr = parse_with_mode(src, ParserMode::Yq).expect(src);
        let trapped = any_subexpr(
            &expr,
            &mut |e| matches!(e, Expr::FirstExpr(inner) if has_key_ctx(inner)),
        );
        assert!(
            !trapped,
            "expected no %key context binding trapped inside FirstExpr for {src}"
        );
    }

    // jq mode is 100% untouched.
    for src in [
        ".l[] | .a[.i]",
        ".[] | .l[].a[.i]",
        ".l | map(.a[.i])",
        ".l[] | .a[.i] |= . + 10",
        ".l[] | del(.a[.i])",
    ] {
        let expr = parse_with_mode(src, ParserMode::Jq).expect(src);
        assert!(!has_key_ctx(&expr), "jq mode must not bind {src}");
    }
}

/// #8028: the cut a `with_dtf` body takes at its once-stage. The predicate every pipe asks
/// (`yq_once_wrapper_splits`) and the cut itself (`yq_once_wrapper_split`) must agree, or the
/// rewrite finds a stage it then cannot cut; and each half is what the doc says. Parsed in jq
/// mode, which has no once-stage rewrite of its own, so the body is as written.
#[test]
fn a_with_dtf_body_is_cut_at_its_once_stage_8028() {
    let jq = |src: &str| parse_with_mode(src, ParserMode::Jq).expect(src);
    let dtf = |layout: &str, body: Expr| {
        Expr::Builtin(Builtin::WithDtf(
            Box::new(Expr::Literal(Literal::String(layout.into()))),
            Box::new(body),
        ))
    };
    let l = |body: &str| dtf("L", jq(body));
    for (stage, halves) in [
        (l("now"), None),
        (l("now | tostring"), None),
        (l("."), None),
        (l("[now]"), None),
        (l("now, now"), None),
        // A layout that reads the node keeps the call per node.
        (
            Expr::Builtin(Builtin::WithDtf(
                Box::new(jq(".fmt")),
                Box::new(jq("test(\"A\") | now")),
            )),
            None,
        ),
        (l("test(\"A\") | now"), Some((l("test(\"A\")"), l("now")))),
        (
            l("ascii_downcase | (strenv(X) | tostring) | length"),
            Some((l("ascii_downcase"), l("strenv(X) | tostring | length"))),
        ),
        (
            dtf(
                "L",
                Expr::pipe(vec![dtf("M", jq("keys | now")), jq("tostring")]),
            ),
            Some((
                dtf("L", dtf("M", jq("keys"))),
                dtf("L", Expr::pipe(vec![dtf("M", jq("now")), jq("tostring")])),
            )),
        ),
    ] {
        let split = yq_once_wrapper_split(&stage, false);
        assert_eq!(
            yq_once_wrapper_splits(&stage, false),
            split.is_some(),
            "{stage:?}"
        );
        assert_eq!(split, halves, "{stage:?}");
    }
}

/// #7716: the recovery from a malformed object entry runs only after a syntax error: a program
/// that parses never reaches it, so it leaves its lexer unbuilt and bison's quiet stretch unset.
#[test]
fn a_program_that_parses_never_reaches_the_entry_recovery_7716() {
    for source in [
        "{a: 1, \"b\": [1, {c: 2}], (\"d\"): {e: .x | .y}, $__loc__, @base64 \"f\": 3,}",
        ". as {a: $x, \"b\": [$y, {c: $z}], $w, (\"k\"): $v} | [$x, $y, $z, $w, $v]",
        "{a: {b: {c: (1 + 2)}}} | {x: \"\\(.a): \\({k: 1})\"}",
    ] {
        let mut parser = Parser::new(source);
        let result = parser.parse_program();
        assert!(result.is_ok(), "{source}: {result:?}");
        assert!(parser.recovery_lexer.is_none(), "{source}");
        assert_eq!(parser.recovery_quiet_until, 0, "{source}");
        assert!(parser.deferred_key_errors.is_empty(), "{source}");
    }
    // A malformed one does.
    let mut parser = Parser::new("{1+2: 3}");
    let result = parser.parse_program();
    assert!(result.is_ok());
    assert!(parser.recovery_lexer.is_some());
    assert_eq!(parser.deferred_key_errors.len(), 2);
}

/// #6854: yq's `|=` body that is a comma starting with a write applies each write in place;
/// jq's `|=` takes the first output of its body, so jq mode keeps the comma as written.
#[test]
fn a_comma_update_body_is_rewritten_in_yq_mode_only_6854() {
    let source = ".a |= (.x = 7, .y = 1)";
    let jq = parse_with_mode(source, ParserMode::Jq).unwrap();
    let yq = parse_with_mode(source, ParserMode::Yq).unwrap();
    let comma_body = |expr: &Expr| match expr {
        Expr::Update { filter, .. } => {
            matches!(&**filter, Expr::Paren(inner) if matches!(&**inner, Expr::Comma(_)))
        }
        _ => false,
    };
    assert!(comma_body(&jq), "jq mode keeps the comma: {jq:?}");
    assert!(!comma_body(&yq), "yq mode applies each write: {yq:?}");
    // A body that starts with a value keeps its comma in both modes.
    let value_first = parse_with_mode(".a |= (5, .x = 7)", ParserMode::Yq).unwrap();
    assert!(comma_body(&value_first), "{value_first:?}");
}

/// #5613, #5616: jq 1.7.1's lexer and yq v4.53.3's both skip only space, tab and newline
/// between tokens; CR, form feed, vertical tab, NBSP, U+0085, U+2028 and U+3000 are refused
/// wherever a token could follow. A CR inside a comment is part of the comment. (The two
/// keyword lookaheads share the predicate with `skip_ws`, but a refusal there is also reached
/// by `skip_ws`, so no row here isolates them.)
#[test]
fn program_whitespace_is_space_tab_newline_only_5613_5616() {
    for mode in [ParserMode::Jq, ParserMode::Yq] {
        for c in [
            '\r', '\x0c', '\x0b', '\u{a0}', '\u{2028}', '\u{85}', '\u{3000}',
        ] {
            for text in [
                format!("1{c}+ 1"),
                format!("{c}1"),
                format!("1{c}"),
                format!("[1,{c}2]"),
                format!("[1] | add{c}"),
                format!("[1] | add{c}(.)"),
                format!("def f: 1;{c}f"),
                format!("def f: 1; f{c}"),
            ] {
                let spaced = text.replace(c, " ");
                let parse = |t: &str| parse_with_mode_and_extensions(t, mode, true);
                if mode == ParserMode::Jq {
                    assert!(parse(&spaced).is_ok(), "control {spaced:?}");
                } else if parse(&spaced).is_err() {
                    continue;
                }
                assert!(parse(&text).is_err(), "{mode:?} mode accepted {text:?}");
            }
        }
        for text in ["1 +\t1", "1 +\n1", "1 # c\r\n+ 1", "# c\r\n1"] {
            assert!(
                parse_with_mode(text, mode).is_ok(),
                "{mode:?} mode rejected {text:?}"
            );
        }
    }
}

/// #5616: three of yq v4.53.3's token regexes absorb Go's `\s*` (space, tab, newline, form feed,
/// CR): `:`, the six comparison operators and `comments=` / `comments|=`. yq mode accepts a CR
/// or form feed next to those and nowhere else; jq mode accepts it nowhere.
#[test]
fn yq_mode_absorbs_go_space_at_the_colon_comparisons_and_comments_5616() {
    for c in ['\r', '\x0c'] {
        for text in [
            format!("{{\"a\":{c}1}}"),
            format!("{{\"a\" :{c}1,\"b\":{c}2}}"),
            format!(".a =={c}1"),
            format!(".a {c}== 1"),
            format!("1{c}!= 2"),
            format!("1 <{c}2"),
            format!("1 <={c}2"),
            format!("1{c}{c}> 0"),
            format!(".a comments{c}= \"x\""),
            format!(".a comments{c}|= \"x\""),
        ] {
            assert!(
                parse_with_mode(&text, ParserMode::Yq).is_ok(),
                "yq mode rejected {text:?}"
            );
            assert!(
                parse_with_mode(&text, ParserMode::Jq).is_err(),
                "jq mode accepted {text:?}"
            );
        }
        for text in [
            format!("{{\"a\"{c}:1}}"),
            format!("{{\"a\":1,{c}\"b\":2}}"),
            format!(".a ={c}1"),
            format!("1 +{c}1"),
            format!(".a head_comment{c}= \"x\""),
            format!(".a comments ={c}\"x\""),
        ] {
            assert!(
                parse_with_mode(&text, ParserMode::Yq).is_err(),
                "yq mode accepted {text:?}"
            );
        }
    }
}

/// #5629: in yq mode a chain of comparisons folds from the right (`a == b == c` is
/// `a == (b == c)`), because yq's shunting-yard pops only a strictly higher precedence and all
/// six operators share one. jq mode refuses a second operator.
#[test]
fn a_comparison_chain_folds_from_the_right_in_yq_mode_only_5629() {
    let Expr::Compare { op, left, right } = parse_with_mode("1 == 2 != 3", ParserMode::Yq).unwrap()
    else {
        panic!("not a comparison");
    };
    assert_eq!(op, CompareOp::Eq);
    assert!(matches!(*left, Expr::Literal(_)));
    let Expr::Compare { op, left, right } = *right else {
        panic!("the right side is not the rest of the chain");
    };
    assert_eq!(op, CompareOp::Ne);
    assert!(matches!(
        (*left, *right),
        (Expr::Literal(_), Expr::Literal(_))
    ));
    for text in ["1 == 2 != 3", "1 < 2 < 3", "1 + 1 == 2 == true"] {
        assert!(
            parse_with_mode(text, ParserMode::Jq).is_err(),
            "jq mode accepted {text:?}"
        );
    }
    let long = vec!["1"; 5_000].join(" == ");
    assert!(parse_with_mode(&long, ParserMode::Yq).is_err());
}

/// #5591: a reserved word is no `def` name, bare parameter or `import ... as` namespace, in
/// jq mode, with jq's own lookahead list and the error at the word; a `$name`, `not` and
/// `__loc__` are not reserved there; and yq mode, whose lexer is its own, keeps its answers.
#[test]
fn a_reserved_word_is_not_a_name_in_jq_mode_5591() {
    for word in JQ_RESERVED_WORDS {
        for (text, expecting, at) in [
            (format!("def {word}: 1; 2"), "IDENT", 4),
            (format!("def f({word}): 1; 2"), "IDENT or BINDING", 6),
            (format!("def f(a; {word}): 1; 2"), "IDENT or BINDING", 9),
            (format!("import \"m\" as {word}; 1"), "IDENT or BINDING", 14),
        ] {
            let error = parse_program(&text).unwrap_err();
            assert_eq!(
                (error.message.as_str(), error.position),
                (
                    format!("syntax error, unexpected {word}, expecting {expecting}").as_str(),
                    at
                ),
                "{text:?}"
            );
        }
    }
    for text in [
        "def not: 1; 2",
        "def __loc__: 1; 2",
        "def f($if): $if; f(1)",
        "2 as $then | $then",
        "import \"m\" as $if; 1",
        "def f(not; __loc__): 1; 2",
    ] {
        parse_program(text).unwrap_or_else(|e| panic!("{text:?}: {}", e.message));
    }
    // yq's lexer has its own words (`def` is behind `--jq-extensions` there at all), and mode
    // decides: nothing here changes what it accepts.
    for text in ["def if: 1; 2", "def f(then): 1; 2"] {
        assert!(
            parse_program_with_mode_and_extensions(text, ParserMode::Yq, true).is_ok(),
            "{text:?}"
        );
    }
}

/// #5351: a text of definitions alone and one with a main expression after them build the
/// same tree, so `has_main_expr` is what tells a library that may be loaded from one that
/// jq refuses.
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // jq object literals read like format arguments
fn program_records_whether_a_main_expression_follows_the_definitions_5351() {
    for (text, has_main) in [
        ("", false),
        ("   # a comment\n", false),
        ("def f: 1;", false),
        ("def f: 1; def g: f;", false),
        ("module {a:1}; import \"m\" as m; def f: 1;", false),
        (".", true),
        ("def f: 1; .", true),
        ("def f: 1; f", true),
        ("import \"m\" as m; 1", true),
    ] {
        let program = parse_program(text).unwrap();
        assert_eq!(program.has_main_expr, has_main, "{text:?}");
    }
    assert!(Program::from_expr(Expr::Identity).has_main_expr);
    assert!(!Program::default().has_main_expr);
}

/// #2648: `filename` is real yq's builtin and not jq's, so only yq mode
/// parses it as one; jq mode leaves it an ordinary (undefined) call.
#[test]
fn filename_is_a_builtin_in_yq_mode_only_2648() {
    let yq = parse_with_mode("filename", ParserMode::Yq).unwrap();
    assert!(matches!(yq, Expr::Builtin(Builtin::Filename)), "{yq:?}");
    let jq = parse_with_mode("filename", ParserMode::Jq).unwrap();
    assert!(!matches!(jq, Expr::Builtin(Builtin::Filename)), "{jq:?}");
    // A longer name that merely starts with it is not the builtin.
    let longer = parse_with_mode("filenames", ParserMode::Yq).unwrap();
    assert!(
        !matches!(longer, Expr::Builtin(Builtin::Filename)),
        "{longer:?}"
    );
}

/// #2126: a `del()` argument in yq mode keeps a string bracket key (`.["k"]`, `.[("k")]`) as the
/// computed key it is, where it folds into the `.k` field step everywhere else; jq mode, and an
/// integer key, always fold.
#[test]
fn a_string_bracket_key_stays_computed_only_in_a_yq_del_argument_2126() {
    let has_bracket = |expr: &Expr| any_subexpr(expr, &mut |e| matches!(e, Expr::IndexExpr { .. }));
    for src in [r#".["k"]"#, r#".[("k")]"#, r#".a["k"]"#] {
        let del = format!("del({src})");
        let yq = parse_with_mode(&del, ParserMode::Yq).unwrap();
        assert!(has_bracket(&yq), "{del}: {yq:?}");
        let jq = parse_with_mode(&del, ParserMode::Jq).unwrap();
        assert!(!has_bracket(&jq), "{del}: {jq:?}");
        // Outside `del()` the two spellings are one AST, as before.
        let read = parse_with_mode(src, ParserMode::Yq).unwrap();
        assert!(!has_bracket(&read), "{src}: {read:?}");
    }
    // The flag ends with the argument.
    let after = parse_with_mode(r#"del(.a) | .["k"]"#, ParserMode::Yq).unwrap();
    assert!(!has_bracket(&after), "{after:?}");
    // An integer key keeps folding to a static index inside `del()` too.
    let yq = parse_with_mode("del(.[0])", ParserMode::Yq).unwrap();
    assert!(!has_bracket(&yq), "{yq:?}");
    assert_eq!(
        parse_with_mode(".k", ParserMode::Yq).unwrap(),
        Expr::Field("k".into())
    );
}

#[test]
fn test_identity() {
    assert_eq!(parse(".").unwrap(), Expr::Identity);
    assert_eq!(parse(" . ").unwrap(), Expr::Identity);
}

#[test]
fn test_field_access() {
    assert_eq!(parse(".foo").unwrap(), Expr::Field("foo".into()));
    assert_eq!(parse(".foo_bar").unwrap(), Expr::Field("foo_bar".into()));
    assert_eq!(parse(".foo123").unwrap(), Expr::Field("foo123".into()));
    assert_eq!(parse("._private").unwrap(), Expr::Field("_private".into()));
}

#[test]
fn test_index() {
    assert_eq!(parse(".[0]").unwrap(), Expr::index(0));
    assert_eq!(parse(".[42]").unwrap(), Expr::index(42));
    assert_eq!(parse(".[-1]").unwrap(), Expr::index(-1));
    assert_eq!(parse(".[ 0 ]").unwrap(), Expr::index(0));
}

#[test]
fn test_iterate() {
    assert_eq!(parse(".[]").unwrap(), Expr::Iterate);
    assert_eq!(parse(".[ ]").unwrap(), Expr::Iterate);
}

#[test]
fn test_slice() {
    assert_eq!(parse(".[1:3]").unwrap(), Expr::slice(Some(1), Some(3)));
    assert_eq!(parse(".[1:]").unwrap(), Expr::slice(Some(1), None));
    assert_eq!(parse(".[:3]").unwrap(), Expr::slice(None, Some(3)));
    // `[:]` is a syntax error in jq mode (#4407) and a full slice in yq mode (it returns the
    // whole array), not an iterate
    assert!(parse(".[:]").is_err());
    assert!(parse(".[ : ]").is_err());
    assert!(parse(".a[:]?").is_err());
    assert_eq!(
        parse_with_mode(".[:]", ParserMode::Yq).unwrap(),
        Expr::slice(None, None)
    );
}

#[test]
fn test_optional() {
    assert_eq!(
        parse(".foo?").unwrap(),
        Expr::Optional(Box::new(Expr::Field("foo".into())))
    );
}

/// jq accepts postfix `?` after any Term, not just a path expression
/// (#367). These cover the forms that used to fail with "unexpected
/// character '?'" because only the dot-field and index-bracket
/// productions checked for a trailing `?`.
#[test]
fn test_optional_after_builtin() {
    assert_eq!(
        parse("length?").unwrap(),
        Expr::Optional(Box::new(Expr::Builtin(Builtin::Length)))
    );
    assert_eq!(
        parse("keys?").unwrap(),
        Expr::Optional(Box::new(Expr::Builtin(Builtin::Keys)))
    );
    assert_eq!(
        parse("tonumber?").unwrap(),
        Expr::Optional(Box::new(Expr::Builtin(Builtin::ToNumber)))
    );
}

#[test]
fn test_optional_after_parenthesized_expr() {
    assert_eq!(
        parse("(.a)?").unwrap(),
        Expr::Optional(Box::new(Expr::Paren(Box::new(Expr::Field("a".into())))))
    );
    assert_eq!(
        parse("(1)?").unwrap(),
        Expr::Optional(Box::new(Expr::Paren(Box::new(Expr::Literal(
            Literal::number_literal("1".to_string())
        )))))
    );
}

/// #7558: `split`/`splits`' flags and `combinations`' count are collected and checked
/// ahead of the call when they hold a `?//`, and left in their slot otherwise, where several
/// values still land in one array (`split(","; ("g", null))` is one split).
#[test]
fn test_collected_arg_with_an_alternative_bind_is_settled_first_7558() {
    for (program, splits) in [
        (r#"split(","; [1] as $q ?// $b | "g")"#, false),
        (r#"splits(","; [1] as $q ?// $b | "g")"#, true),
    ] {
        let Expr::As { var, body, .. } = parse(program).unwrap() else {
            panic!("{program}: expected `$re` bound first");
        };
        assert_eq!(var, COLLECTED_RE_VAR);
        let Expr::As { expr, var, body } = *body else {
            panic!("{program}: expected the flags collected");
        };
        assert_eq!(var, COLLECTED_VALUES_VAR);
        assert!(matches!(*expr, Expr::Array(_)), "{program}: {expr:?}");
        match (*body, splits) {
            (Expr::Builtin(Builtin::SplitsFlags(re, _)), true)
            | (Expr::Builtin(Builtin::SplitRegex(re, _)), false) => {
                assert!(matches!(*re, Expr::Var(name) if name == COLLECTED_RE_VAR));
            }
            (other, _) => panic!("{program}: {other:?}"),
        }
    }
    let Expr::As { var, body, .. } = parse(r"combinations([1] as $q ?// $b | 2)").unwrap() else {
        panic!("expected the count collected");
    };
    assert_eq!(var, COLLECTED_VALUES_VAR);
    assert!(matches!(*body, Expr::Builtin(Builtin::CombinationsN(_))));
    // `in(xs)` is its definition, `. as $x | xs | has($x)`, so the input is bound first.
    let Expr::As { expr, var, body } = parse(r"in([1] as $q ?// $b | {})").unwrap() else {
        panic!("expected `in`'s input bound first");
    };
    assert_eq!(var, IN_INPUT_VAR);
    assert!(matches!(*expr, Expr::Identity));
    assert!(matches!(*body, Expr::Pipe(_)), "{body:?}");
    assert!(matches!(
        parse(r#"in({"a": 1})"#).unwrap(),
        Expr::Builtin(Builtin::In(_))
    ));
    // No `?//`: untouched, several values and all.
    assert!(matches!(
        parse(r#"split(","; ("g", null))"#).unwrap(),
        Expr::Builtin(Builtin::SplitRegex(..))
    ));
    assert!(matches!(
        parse("combinations(1, 2)").unwrap(),
        Expr::Builtin(Builtin::CombinationsN(_))
    ));
}

/// #3487: a builtin whose argument holds a `?//` bind is parsed as `K as $v | B($v)`, so
/// the evaluators drive the argument through the `as` machinery; one without, and a
/// closure parameter, are left as written.
#[test]
fn test_builtin_value_arg_with_an_alternative_bind_is_bound_first_3487() {
    let bound = parse(r#""ab" | startswith([1] as $q ?// $b | "a")"#).unwrap();
    let Expr::Pipe(stages) = bound else {
        panic!("expected a pipe, got {bound:?}");
    };
    let Expr::As { expr, var, body } = &stages[1] else {
        panic!("expected Expr::As, got {:?}", stages[1]);
    };
    assert!(matches!(expr.as_ref(), Expr::AsPattern { patterns, .. } if patterns.len() == 2));
    assert_eq!(var, VALUE_ARG_VAR);
    assert!(matches!(
        body.as_ref(),
        Expr::Builtin(Builtin::Startswith(arg)) if matches!(arg.as_ref(), Expr::Var(name) if name == VALUE_ARG_VAR)
    ));

    // A shadowing definition is left to `wrap_shadowable_call`: the call stays a builtin
    // shape it can read back.
    let shadowed = parse(r#"def has(x): 1; has([1] as $q ?// $b | "a")"#).unwrap();
    assert!(
        format!("{shadowed:?}").contains("Builtin(Has("),
        "{shadowed:?}"
    );

    // No `?//` in the argument: untouched.
    assert!(matches!(
        parse(r#"startswith("a")"#).unwrap(),
        Expr::Builtin(Builtin::Startswith(_))
    ));
    // A closure parameter is not bound once per value: `map(f)` with a `?//` in `f` is jq's
    // own `def map(f): [.[] | f];`, `f` passed as the closure (#7602).
    assert!(matches!(
        parse("map([1] as $q ?// $b | $b)").unwrap(),
        Expr::FuncDef { name, then, .. } if name == MAP_DEF && matches!(
            then.as_ref(),
            Expr::FuncCall { args, .. } if matches!(args.as_slice(), [Expr::AsPattern { .. }])
        )
    ));
    assert!(matches!(
        parse("map([1] as $q | $q)").unwrap(),
        Expr::Builtin(Builtin::Map(_))
    ));
    // `error(msg)` is jq's `msg|error`.
    assert!(matches!(
        parse("error([1] as $q ?// $b | $b)").unwrap(),
        Expr::Pipe(stages) if matches!(stages.as_slice(), [_, Expr::Error(None)])
    ));
    assert!(matches!(
        parse(r#"error("x")"#).unwrap(),
        Expr::Error(Some(_))
    ));
    // `value_arg`/`with_value_arg` agree on which builtins have one.
    let has = Builtin::Has(Box::new(Expr::Identity));
    assert!(matches!(has.value_arg(), Some(Expr::Identity)));
    assert!(matches!(
        has.with_value_arg(Expr::Var("x".to_string())),
        Some(Builtin::Has(arg)) if matches!(*arg, Expr::Var(_))
    ));
    assert!(Builtin::Map(Box::new(Expr::Identity)).value_arg().is_none());
    assert!(Builtin::Type.with_value_arg(Expr::Identity).is_none());
}

/// #7474: a value argument that can yield more than one value is bound first, in jq's
/// nesting order, from the outermost argument down to the innermost one that needs it; a
/// call whose arguments each yield one value (an array or object construction included)
/// keeps its builtin shape, and yq mode never binds a generator.
#[test]
fn test_builtin_generator_value_args_are_bound_in_jq_order_7474() {
    // One argument.
    let bound = parse("ltrimstr(.[])").unwrap();
    assert!(
        matches!(&bound, Expr::As { var, body, .. } if var == VALUE_ARG_VAR
                && matches!(body.as_ref(), Expr::Builtin(Builtin::Ltrimstr(_)))),
        "{bound:?}"
    );
    // `setpath(p; v)` nests `v` outermost; a generator `p` binds `v` too, so `v` is still
    // evaluated first.
    let Expr::As {
        expr: outer,
        var: outer_var,
        body,
    } = parse("setpath(.[]; 1)").unwrap()
    else {
        panic!("expected an outer binding");
    };
    assert_eq!(
        (outer.as_ref(), outer_var.as_str()),
        (
            &Expr::Literal(Literal::number_literal("1".to_string())),
            VALUE_ARG_VARS[0]
        )
    );
    assert!(
        matches!(body.as_ref(), Expr::As { expr, var, body }
                if matches!(expr.as_ref(), Expr::Iterate) && var == VALUE_ARG_VARS[1]
                && matches!(body.as_ref(), Expr::Builtin(Builtin::SetPath(p, v))
                    if matches!(p.as_ref(), Expr::Var(n) if n == VALUE_ARG_VARS[1])
                    && matches!(v.as_ref(), Expr::Var(n) if n == VALUE_ARG_VARS[0]))),
        "{body:?}"
    );
    // A generator `v` binds only `v`: `p` is inner and stays in place.
    assert!(matches!(
        parse("setpath([\"a\"]; .[])").unwrap(),
        Expr::As { body, .. } if matches!(body.as_ref(), Expr::Builtin(Builtin::SetPath(p, _))
            if matches!(p.as_ref(), Expr::Array(_)))
    ));
    // `sub`'s replacement is a closure: a generator there is not bound.
    assert!(matches!(
        parse(r#"sub("a"; ("X", "Y"))"#).unwrap(),
        Expr::Builtin(Builtin::Sub(..))
    ));
    // Single-valued arguments, constructions included, keep the builtin shape.
    for program in [
        r#"getpath(["a", "b"])"#,
        r#"contains({"a": [1, 2]})"#,
        r#"test("a"; "i")"#,
        "has($k)",
        "pow(.a; 2)",
    ] {
        let parsed = parse(program).unwrap();
        assert!(matches!(parsed, Expr::Builtin(_)), "{program}: {parsed:?}");
    }
    // yq mode keeps the call as written.
    let yq = parse_with_mode(r#"has(("a", "b"))"#, ParserMode::Yq).unwrap();
    assert!(format!("{yq:?}").contains("Builtin(Has("), "{yq:?}");
    assert!(!format!("{yq:?}").contains("As {"), "{yq:?}");
}

#[test]
fn test_optional_after_function_call() {
    match parse("first(.[])?").unwrap() {
        Expr::Optional(inner) => assert!(matches!(*inner, Expr::FirstExpr(_))),
        other => panic!("expected Expr::Optional, got {other:?}"),
    }
    match parse(r#"getpath(["a"])?"#).unwrap() {
        Expr::Optional(inner) => {
            assert!(matches!(*inner, Expr::Builtin(Builtin::GetPath(_))));
        }
        other => panic!("expected Expr::Optional, got {other:?}"),
    }
    match parse(r#"setpath(["a"];1)?"#).unwrap() {
        Expr::Optional(inner) => {
            assert!(matches!(*inner, Expr::Builtin(Builtin::SetPath(_, _))));
        }
        other => panic!("expected Expr::Optional, got {other:?}"),
    }
}

#[test]
fn test_optional_after_variable_and_identity() {
    assert_eq!(
        parse("$x?").unwrap(),
        Expr::Optional(Box::new(Expr::Var("x".into())))
    );
    assert_eq!(
        parse(".?").unwrap(),
        Expr::Optional(Box::new(Expr::Identity))
    );
}

#[test]
fn test_chained() {
    assert_eq!(
        parse(".foo.bar").unwrap(),
        Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),].into())
    );

    assert_eq!(
        parse(".foo[0]").unwrap(),
        Expr::Pipe(vec![Expr::Field("foo".into()), Expr::index(0),].into())
    );

    assert_eq!(
        parse(".foo.bar[0].baz").unwrap(),
        Expr::Pipe(
            vec![
                Expr::Field("foo".into()),
                Expr::Field("bar".into()),
                Expr::index(0),
                Expr::Field("baz".into()),
            ]
            .into()
        )
    );

    assert_eq!(
        parse(".users[].name").unwrap(),
        Expr::Pipe(
            vec![
                Expr::Field("users".into()),
                Expr::Iterate,
                Expr::Field("name".into()),
            ]
            .into()
        )
    );
}

#[test]
fn test_comma() {
    assert_eq!(
        parse(".foo, .bar").unwrap(),
        Expr::Comma(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),])
    );

    assert_eq!(
        parse(".a, .b, .c").unwrap(),
        Expr::Comma(vec![
            Expr::Field("a".into()),
            Expr::Field("b".into()),
            Expr::Field("c".into()),
        ])
    );
}

/// `|` is the loosest operator and `,` binds tighter, so a pipe stage is a
/// comma list — not the other way round (#462).
///
/// These assert the AST *shape*, because the failure this pins was silent
/// at the value level: `1,2,3 | . * 2` still produced three outputs, just
/// with the first two untransformed.
#[test]
fn test_comma_binds_tighter_than_pipe() {
    let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));

    // (1,2) | 3 — not 1, (2 | 3)
    assert_eq!(
        parse("1,2 | 3").unwrap(),
        Expr::Pipe(vec![Expr::Comma(vec![int(1), int(2)]), int(3)].into())
    );

    // Every stage is a comma list, so both sides group.
    assert_eq!(
        parse("1,2 | 3,4").unwrap(),
        Expr::Pipe(
            vec![
                Expr::Comma(vec![int(1), int(2)]),
                Expr::Comma(vec![int(3), int(4)]),
            ]
            .into()
        )
    );

    // A pipe of three stages stays flat, with only the comma stage nested.
    assert_eq!(
        parse(".a | 1,2 | .b").unwrap(),
        Expr::Pipe(
            vec![
                Expr::Field("a".into()),
                Expr::Comma(vec![int(1), int(2)]),
                Expr::Field("b".into()),
            ]
            .into()
        )
    );

    // Explicit parens were the old workaround; they must still mean the
    // same thing they always did.
    assert_eq!(
        parse("(1,2) | 3").unwrap(),
        Expr::Pipe(
            vec![
                Expr::Paren(Box::new(Expr::Comma(vec![int(1), int(2)]))),
                int(3),
            ]
            .into()
        )
    );

    // A comma with no pipe is still a bare comma — no spurious Pipe wrapper.
    assert_eq!(parse("1,2").unwrap(), Expr::Comma(vec![int(1), int(2)]));
}

/// The mirror image of the test above, for yq mode (#2420).
///
/// Real yq's precedence table (`pkg/yqlib/operation.go`, v4.53.3) gives
/// `pipeOpType` **30** and `unionOpType` (`,`) **10**, so `A, B | C` is
/// `A, (B | C)` there — the opposite of jq's `parser.y`. ADR-0018 rule 2
/// says the *mode* decides, so the load-bearing assertion here is that the
/// **same source text parses to two different ASTs** depending on
/// `ParserMode`, not that either shape exists in isolation.
/// #2451 rule 2: in yq mode a union whose *innermost* pair is two
/// identity-transparent operands drops the second one at parse time.
///
/// Real yq's `,` appends its right operand only when the two operands
/// return different backing lists (`operator_union.go:32`, v4.53.3), and
/// `.` returns its input context object verbatim. Chained `,` is
/// right-associative there, so only the innermost pair can ever collapse
/// -- which, over this parser's flat operand list, is one `pop`.
///
/// The survivor stays wrapped in a one-branch `Expr::Comma`, because a
/// union always builds a fresh list and so an *enclosing* union must
/// still append it: `(.a, .b) | ((., .), .)` prints 4 lines in real yq,
/// which unwrapping to a bare `Expr::Identity` would turn into 2.
///
/// jq mode never collapses -- `jq -c '(.a, .b) | (., .)'` prints four
/// lines (captured from /usr/bin/jq 1.7.1).
#[test]
fn test_yq_union_of_two_identities_yields_the_list_once_2451() {
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
    let id = Expr::Identity;

    // The innermost pair collapses; the survivor keeps its union wrapper.
    assert_eq!(yq("., ."), Expr::Comma(vec![id.clone()]));
    assert_eq!(yq("., ., ."), Expr::Comma(vec![id.clone(), id.clone()]));
    assert_eq!(
        yq("., ., ., ."),
        Expr::Comma(vec![id.clone(), id.clone(), id.clone()])
    );

    // Transparent through parens and through a pipe of identities --
    // `pipeOperator` reuses its left side's list rather than copying it.
    assert_eq!(
        yq("(.), ."),
        Expr::Comma(vec![Expr::Paren(Box::new(id.clone()))])
    );
    assert_eq!(
        yq(". | ., ."),
        Expr::Comma(vec![Expr::Pipe(vec![id.clone(), id.clone()].into())])
    );

    // A non-transparent operand on either side of the innermost pair
    // blocks the collapse; every operand still contributes.
    assert_eq!(
        yq("., ., .c"),
        Expr::Comma(vec![id.clone(), id.clone(), Expr::Field("c".into())])
    );
    assert_eq!(
        yq(".c, ."),
        Expr::Comma(vec![Expr::Field("c".into()), id.clone()])
    );

    // A nested union is a fresh list, so the outer pair does not collapse
    // even though the inner one did.
    assert_eq!(
        yq("(., .), ."),
        Expr::Comma(vec![
            Expr::Paren(Box::new(Expr::Comma(vec![id.clone()]))),
            id.clone(),
        ])
    );

    // jq mode is untouched: `parse_comma_expr` has no collapse at all.
    assert_eq!(parse("., .").unwrap(), Expr::Comma(vec![id.clone(), id]));
}

/// #3397: in jq mode an `as` binds only the Term before it and its body
/// runs to the end of the enclosing expression, so an operator before the
/// Term takes the whole binding as its right operand; yq binds the whole
/// left expression. Both spellings are pinned side by side so neither
/// mode can drift onto the other's rule.
#[test]
fn test_as_binds_only_the_preceding_term_in_jq_mode_3397() {
    let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
    let is_as = |e: &Expr| matches!(e, Expr::As { .. });

    // `2 * 1 as $x | $x + 10` is `2 * (1 as $x | $x + 10)` in jq.
    let product = parse("2 * 1 as $x | $x + 10").unwrap();
    assert!(
        matches!(
            &product,
            Expr::Arithmetic { op: ArithOp::Mul(_), left, right, .. }
                if **left == int(2) && is_as(right)
        ),
        "{product:?}"
    );
    // ... and `(2 * 1) as $x | $x + 10` in yq.
    assert!(is_as(&yq("2 * 1 as $x | $x + 10")));

    // Unary minus covers the whole binding: `-1 as $i | $i` is
    // `-(1 as $i | $i)` in jq, with `$i` bound to the *positive* literal.
    let negated = parse("-1 as $i | $i").unwrap();
    assert!(
        matches!(
            &negated,
            Expr::Negate(inner)
                if matches!(&**inner, Expr::As { expr, .. } if **expr == int(1))
        ),
        "{negated:?}"
    );

    // jq's `'-' Exp` also covers the multiplicative chain after its
    // operand: `-.a * 2` is `-(.a * 2)`, and so is `-2 * 3`. yq has no
    // unary minus (#8048), only a negative number token: `-2 * 3` is
    // `(-2) * 3` there.
    assert!(matches!(
        parse("-.a * 2").unwrap(),
        Expr::Negate(inner) if matches!(*inner, Expr::Arithmetic { .. })
    ));
    assert!(matches!(
        parse("-2 * 3").unwrap(),
        Expr::Negate(inner) if matches!(*inner, Expr::Arithmetic { .. })
    ));
    assert!(matches!(yq("-2 * 3"), Expr::Arithmetic { .. }));
    assert_eq!(
        parse_with_mode("-.a * 2", ParserMode::Yq)
            .unwrap_err()
            .message,
        "'-' expects 2 args but there is 1"
    );
    // A plain negative literal still folds its sign, so `.[-1]` keeps
    // its static index fast path.
    assert_eq!(parse("-1").unwrap(), int(-1));
    assert!(matches!(parse(".[-1]").unwrap(), Expr::Index { .. }));

    // A `catch` handler scopes the binding inside it.
    assert!(matches!(
        parse("try 1 catch 0 as $v | $v").unwrap(),
        Expr::Try { catch: Some(handler), .. } if is_as(&handler)
    ));
}

/// #3397: what a binding's body cannot take is a second non-associative
/// operator, which jq rejects. The operator ladder above the binding
/// must not take the finished binding as *its* left operand.
#[test]
fn test_second_non_associative_operator_after_a_binding_is_rejected_3397() {
    for src in [
        "1 as $x | $x == 1 == 1",
        "1 as $x | $x < 2 > 1",
        "1 as $x | .a = 1 = 2",
        "1 as $x | .a += 1 |= 2",
        "1 as $x | .a //= 1 //= 2",
        "-1 as $x | $x == 1 == 1",
        "[1 as $x | $x <= 2 != 3]",
        "(1 + 2 as $x | $x < 3 < 4)",
    ] {
        assert!(parse(src).is_err(), "`{src}` must be a parse error");
    }
    // The parenthesised spellings, and one comparison per binding, parse.
    for src in [
        "1 as $x | ($x == 1) == true",
        "(1 as $x | $x == 1) == true",
        "1 as $x | $x == 1",
        "[1 as $x | $x == 1] == [true]",
    ] {
        assert!(parse(src).is_ok(), "`{src}` must parse");
    }
}

#[test]
fn test_yq_mode_and_or_bind_looser_than_pipe_2506() {
    let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
    let f = |n: &str| Expr::Field(n.into());
    let and = |l: Expr, r: Expr| Expr::And(Box::new(l), Box::new(r));
    let or = |l: Expr, r: Expr| Expr::Or(Box::new(l), Box::new(r));

    // yq: `and`/`or` are precedence 20, `|` is 30 -- the pipe is consumed
    // into the *left* operand. jq ranks `|` loosest, so the pipe wins.
    assert_eq!(
        yq(".a | 1 and .b"),
        and(Expr::Pipe(vec![f("a"), int(1)].into()), f("b"))
    );
    assert_eq!(
        parse(".a | 1 and .b").unwrap(),
        Expr::Pipe(vec![f("a"), and(int(1), f("b"))].into())
    );

    // One precedence for both, popped only on strictly greater, so an
    // `and`/`or` chain nests to the right in yq and to the left in jq.
    assert_eq!(yq("1 and 2 or 3"), and(int(1), or(int(2), int(3))));
    assert_eq!(
        parse("1 and 2 or 3").unwrap(),
        or(and(int(1), int(2)), int(3))
    );
    assert_eq!(yq("1 and 2 and 3"), and(int(1), and(int(2), int(3))));
    assert_eq!(
        parse("1 and 2 and 3").unwrap(),
        and(and(int(1), int(2)), int(3))
    );

    // `,` (10) is still looser than `and`/`or` (20), in both modes, so a
    // comma operand is a whole boolean chain.
    assert_eq!(
        yq("1 and 2, 3"),
        Expr::Comma(vec![and(int(1), int(2)), int(3)])
    );

    // `//` (42) and `=` (40) outrank `and`/`or` in yq; in jq they are
    // looser than `or`, so the two modes bracket these the other way.
    assert_eq!(
        yq(".a // .b or 1"),
        or(
            Expr::Alternative(Box::new(f("a")), Box::new(f("b"))),
            int(1)
        )
    );
    assert_eq!(
        parse(".a // .b or 1").unwrap(),
        Expr::Alternative(Box::new(f("a")), Box::new(or(f("b"), int(1))))
    );

    // Parentheses are a boundary the shunting yard cannot see across, so
    // they restore jq's grouping -- which is what leaves `select(.x and
    // .y)`, `[...]` contents and object values parsing per operand.
    assert_eq!(
        yq(".a | (1 and .b)"),
        Expr::Pipe(vec![f("a"), Expr::Paren(Box::new(and(int(1), f("b")))),].into())
    );

    // An object value carries the level too (yq's `:` is precedence 15,
    // under `and`/`or`'s 20), and still stops at the entry-separating `,`.
    assert_eq!(
        yq(r#"{"k": .a | .b and .c}"#),
        Expr::Object(vec![ObjectEntry {
            key: ObjectKey::Literal("k".into()),
            value: and(Expr::Pipe(vec![f("a"), f("b")].into()), f("c")),
        }])
    );
}

#[test]
fn test_yq_mode_pipe_binds_tighter_than_comma_2420() {
    let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();

    // One text, two modes, two shapes.
    assert_eq!(
        parse("1,2 | 3").unwrap(),
        Expr::Pipe(vec![Expr::Comma(vec![int(1), int(2)]), int(3)].into())
    );
    assert_eq!(
        yq("1,2 | 3"),
        Expr::Comma(vec![int(1), Expr::Pipe(vec![int(2), int(3)].into())])
    );

    // The comma stays n-ary at the top and every operand is a whole pipe
    // chain, so `1,2 | 3,4` is three operands, not two comma stages.
    assert_eq!(
        yq("1,2 | 3,4"),
        Expr::Comma(vec![
            int(1),
            Expr::Pipe(vec![int(2), int(3)].into()),
            int(4)
        ])
    );

    // `.a | 1,2 | .b` is `(.a | 1), (2 | .b)` — two independent chains.
    assert_eq!(
        yq(".a | 1,2 | .b"),
        Expr::Comma(vec![
            Expr::Pipe(vec![Expr::Field("a".into()), int(1)].into()),
            Expr::Pipe(vec![int(2), Expr::Field("b".into())].into()),
        ])
    );

    // Parentheses are a boundary the shunting yard cannot see across, so
    // they restore jq's grouping in yq mode too.
    assert_eq!(
        yq("(1,2) | 3"),
        Expr::Pipe(
            vec![
                Expr::Paren(Box::new(Expr::Comma(vec![int(1), int(2)]))),
                int(3),
            ]
            .into()
        )
    );

    // Construction brackets are *not* such a boundary: they scope
    // evaluation, not precedence.
    assert_eq!(
        yq("[1,2 | 3]"),
        Expr::Array(Box::new(Expr::Comma(vec![
            int(1),
            Expr::Pipe(vec![int(2), int(3)].into()),
        ])))
    );
    assert_eq!(
        parse("[1,2 | 3]").unwrap(),
        Expr::Array(Box::new(Expr::Pipe(
            vec![Expr::Comma(vec![int(1), int(2)]), int(3),].into()
        )))
    );

    // Neither operator alone changes shape, in either mode.
    assert_eq!(yq("1,2"), Expr::Comma(vec![int(1), int(2)]));
    assert_eq!(yq("1 | 2"), Expr::Pipe(vec![int(1), int(2)].into()));
}

/// `as` binds below the comma: its body swallows the rest of the
/// expression, so only the *last* comma operand is bound (#462).
#[test]
fn test_as_binds_inside_comma_operand() {
    let int = |i: i64| Expr::Literal(Literal::number_literal(i.to_string()));

    // 1, (2 as $x | $x) — not (1,2) as $x | $x
    assert_eq!(
        parse("1,2 as $x | $x").unwrap(),
        Expr::Comma(vec![
            int(1),
            Expr::As {
                expr: Box::new(int(2)),
                var: "x".into(),
                body: Box::new(Expr::Var("x".into())),
            },
        ])
    );

    // The binding body is a full expression, comma included.
    assert_eq!(
        parse("1 as $x | 2,3").unwrap(),
        Expr::As {
            expr: Box::new(int(1)),
            var: "x".into(),
            body: Box::new(Expr::Comma(vec![int(2), int(3)])),
        }
    );
}

/// Object values are jq's `ExpD`, not `Exp`: the `,` inside `{...}`
/// separates entries and must not be swallowed by a value (#462).
#[test]
fn test_object_value_stops_at_comma() {
    let entries = match parse("{a: 1, b: 2}").unwrap() {
        Expr::Object(entries) => entries,
        other => panic!("expected an object, got {other:?}"),
    };
    assert_eq!(entries.len(), 2, "the `,` must separate two entries");
    assert_eq!(
        entries[0].value,
        Expr::Literal(Literal::number_literal("1".to_string()))
    );
    assert_eq!(
        entries[1].value,
        Expr::Literal(Literal::number_literal("2".to_string()))
    );

    // Parens are how a value fans out, and they still work.
    let entries = match parse("{a: (1,2)}").unwrap() {
        Expr::Object(entries) => entries,
        other => panic!("expected an object, got {other:?}"),
    };
    assert_eq!(entries.len(), 1);
    assert!(matches!(entries[0].value, Expr::Paren(_)));

    // A pipe inside a value is still accepted, and still stops at the `,`.
    let entries = match parse("{a: .x | .y, b: 2}").unwrap() {
        Expr::Object(entries) => entries,
        other => panic!("expected an object, got {other:?}"),
    };
    assert_eq!(entries.len(), 2);
    assert!(matches!(entries[0].value, Expr::Pipe(_)));
}

/// #3105: an object-construction value is jq's `ExpD`, not `Exp` -- a
/// `Term` (with unary negation and `|` chains) and *nothing else*. Every
/// accepted/rejected row below is confirmed live against jq 1.7.1.
#[test]
fn test_object_value_is_expd_not_exp_3105() {
    // Rejected by real jq: a bare `Exp`-construct in value position.
    for value in [
        "if true then 1 else 2 end",
        "reduce (1,2) as $i (0;.+$i)",
        "foreach (1,2) as $i (0;.+$i;.)",
        "if true then 1 else 2 end | .",
        "reduce (1,2) as $i (0;.+$i) | .",
        "if true then 1 else 2 end | if true then 3 else 4 end",
        "try .",
        "try . catch .",
        "label $x | 1",
        "def f: 1; 2",
        "1 as $x | $x",
        "1+2",
        "1 - 2",
        "1 * 2",
        "1 / 2",
        "1 % 2",
        "1 == 2",
        "1 and 2",
        "1 or 2",
        "1 ?// 2",
        // A generic trailing `?` demotes any `Exp`, even a Term-shaped
        // call -- `.foo?` (the postfix form) is a Term and stays legal,
        // covered in the accepted set below.
        r#"error("x")?"#,
        "1?",
        "(1)?",
        // Unary minus over a non-Term propagates the rejection, and over
        // `try`/`label`/`def` -- which leave the flag true -- it must
        // still be caught by peeling the negation (jq 1.7.1: exit 3).
        "-if true then 1 else 2 end",
        "-try .",
        "-label $x | 1",
        "-def f: 1; f",
    ] {
        let filter = format!("{{a: {value}}}");
        assert!(
            parse(&filter).is_err(),
            "`{filter}` must be a parse error (jq 1.7.1 rejects it): {filter}"
        );
    }

    // Accepted by real jq: genuine Terms, pipe chains, and full `Exp`s
    // restored by parens/collection syntax.
    for value in [
        "(if true then 1 else 2 end)",
        "(reduce (1,2) as $i (0;.+$i))",
        "(1+2)",
        "(label $x | 1)",
        "1 | 2",
        "-1",
        "-.foo",
        ".",
        ".foo?",
        ".[0]?",
        "..",
        "1[0]",
        "[1,2]",
        "[if true then 1 else 2 end]",
        // `-(try .)` is parse-OK in jq (then runtime-fails): the whole
        // operand is one parenthesized `Term`, and negation of a
        // `Term` is legal (jq 1.7.1: exit 5, not parse error).
        "-(try .)",
        "- -1",
        "--1",
        "$x",
        "$x[]",
        "@base64",
        "foo(1)",
        "break $x",
    ] {
        let filter = format!("{{a: {value}}}");
        assert!(
            parse(&filter).is_ok(),
            "`{filter}` must parse (jq 1.7.1 accepts it)"
        );
    }
}

/// The bodies that jq spells as a full `Exp` accept a bare comma. Before
/// #462 these were parsed one level too tight and rejected it outright.
#[test]
fn test_comma_accepted_in_exp_bodies() {
    assert!(parse("if true then 1,2 else 3 end").is_ok());
    assert!(parse("if true then 1 elif false then 2,3 else 4 end").is_ok());
    assert!(parse("if false then 1 else 2,3 end").is_ok());
    assert!(parse("def f: 1,2; f").is_ok());
    assert!(parse("label $out | 1,2").is_ok());
    assert!(parse("[1,2] as [$a,$b] | $a,$b").is_ok());
    assert!(parse(r#""\(1,2)""#).is_ok());
    assert!(parse("range(1,2; 4)").is_ok());
    assert!(parse("first(1,2)").is_ok());
    assert!(parse("last(1,2)").is_ok());
    assert!(parse("error(1,2)").is_ok());
    assert!(parse("repeat(1,2)").is_ok());
}

/// #3038: a bare (unparenthesized) `if`/`reduce`/`foreach` is not a
/// `Term` in jq's grammar, so `as` cannot follow one directly -- jq
/// 1.7.1 rejects every row here with a compile error, confirmed live.
#[test]
fn test_bare_if_reduce_foreach_before_as_is_rejected() {
    assert!(parse("reduce empty as $i (.; .) as $z | 1").is_err());
    assert!(parse("foreach (1) as $i (.; .) as $z | $z").is_err());
    assert!(parse("if true then . end as $z | $z").is_err());
    assert!(parse("if true then . else 2 end as $z | $z").is_err());
    // Still rejected embedded in a larger expression: the operand
    // immediately before `as` is still the bare `reduce`.
    assert!(parse("1 + reduce empty as $i (.; .) as $z | $z").is_err());

    // The parenthesized form is a genuine `Term` and stays legal, as
    // does every other operand shape that doesn't involve a bare
    // if/reduce/foreach at all.
    assert!(parse("(reduce empty as $i (.; .)) as $z | $z").is_ok());
    assert!(parse("(if true then . end) as $z | $z").is_ok());
    assert!(parse("try . as $z | $z").is_ok());
    assert!(parse("label $f | . as $z | $z").is_ok());
    assert!(parse("def f: .; f as $z | $z").is_ok());
    assert!(parse("1 + 2 as $z | $z").is_ok());

    // A bare if/reduce/foreach used *without* a trailing `as` is
    // unaffected -- this issue is scoped to the `as`-binding position.
    assert!(parse("if true then . end").is_ok());
    assert!(parse("reduce (1,2,3) as $i (0; .+$i)").is_ok());
    assert!(parse("foreach (1,2,3) as $i (0; .+$i; .)").is_ok());
    assert!(parse("[if true then 1 end]").is_ok());
    assert!(parse("[reduce (1,2) as $i (0;.+$i)] as $z | $z").is_ok());

    // A bare if/reduce/foreach at the head of one pipe stage does not
    // leak into a *later*, unrelated stage's own operand -- an earlier
    // draft of this fix left a stale flag from `reduce`'s own parse in
    // place across the `|`, wrongly rejecting the ordinary `.` after it
    // (confirmed live: both rows below are accepted by jq 1.7.1).
    assert!(parse("reduce empty as $i (.;.) | . as $z | $z").is_ok());
    assert!(parse("if true then 1 end | . as $z | $z").is_ok());

    // Any generic `EXPR?` suppression (not the dedicated `.foo?`/
    // `.[0]?` postfix-optional form, which stays a Term) is *also*
    // never a Term in jq's grammar, regardless of what it wraps --
    // confirmed live: even `error("x")?`, wrapping an otherwise
    // Term-shaped function call, is rejected before `as`.
    assert!(parse("1? as $z | $z").is_err());
    assert!(parse("(1)? as $z | $z").is_err());
    assert!(parse("empty? as $z | $z").is_err());
    assert!(parse("(if true then 1 end)? as $z | $z").is_err());
    assert!(parse(".a? as $z | $z").is_ok());

    // Unary minus and `try` each propagate their operand's own
    // term-status rather than fixing one -- confirmed live against jq
    // 1.7.1 for both directions (negating/trying a genuine Term stays
    // legal; wrapping a bare if/reduce/foreach does not).
    assert!(parse("-reduce (1,2,3) as $i (0;.+$i) as $z | $z").is_err());
    assert!(parse("try if true then 1 end as $z | $z").is_err());

    // `reduce`/`foreach`'s own dedicated `as` clause (parsed outside
    // `parse_binding`, via `parse_reduce_expr`/`parse_foreach_expr`
    // directly) carries the identical restriction on its own SOURCE
    // operand -- confirmed live, including nested one level deep.
    assert!(parse("reduce if true then (1,2) else (3,4) end as $i (0;.+$i)").is_err());
    assert!(parse("foreach if true then (1,2) else (3,4) end as $i (0;.+$i;.)").is_err());
    assert!(parse("reduce reduce (1,2) as $j (0;.+$j) as $i (0;.+$i)").is_err());
}

/// `reduce`/`foreach`'s init/update/extract and `until`/`while`'s
/// cond/update now accept a bare comma like the other `Exp` bodies above
/// — the evaluator implements jq's real fanout/fold rules for each slot
/// (`eval_owned_expr_fork`/`finish_fork`, eval.rs), so #534's interim
/// parse-error mitigation (this test used to assert these `is_err()`) is
/// lifted.
#[test]
fn test_comma_accepted_in_reduce_foreach_until_while() {
    assert!(parse("reduce .[] as $x (0; .+$x, .)").is_ok());
    assert!(parse("reduce .[] as $x (0,1; .+$x)").is_ok());
    assert!(parse("foreach .[] as $x (0; .+$x, .)").is_ok());
    assert!(parse("foreach .[] as $x (0,1; .+$x)").is_ok());
    assert!(parse("foreach .[] as $x (0; .+$x; ., .*2)").is_ok());
    assert!(parse("until(.>1; .+1,.)").is_ok());
    assert!(parse("until(.>1,.>2; .+1)").is_ok());
    assert!(parse("while(.<3; .+1,.)").is_ok());
    assert!(parse("while(.<3,.<5; .+1)").is_ok());
}

/// #1201: `reduce`/`foreach`'s `as` clause parses a full destructuring
/// pattern (object or array), not just a bare `$var` -- confirms the
/// resulting AST actually carries a non-`Pattern::Var` pattern (a bare
/// `is_ok()` check alone wouldn't distinguish "parsed the pattern
/// correctly" from "silently produced some other, wrong AST shape").
#[test]
fn test_reduce_foreach_accept_full_pattern_1201() {
    let reduce_obj = parse("reduce .[] as {a: $a} (0; . + $a)").unwrap();
    assert!(matches!(
        reduce_obj,
        Expr::Reduce {
            ref patterns,
            ..
        } if matches!(patterns.as_slice(), [Pattern::Object(_)])
    ));

    let reduce_arr = parse("reduce .[] as [$a, $b] (0; . + $a + $b)").unwrap();
    assert!(matches!(
        reduce_arr,
        Expr::Reduce {
            ref patterns,
            ..
        } if matches!(patterns.as_slice(), [Pattern::Array(_)])
    ));

    let foreach_obj = parse("foreach .[] as {a: $a} (0; . + $a; .)").unwrap();
    assert!(matches!(
        foreach_obj,
        Expr::Foreach {
            ref patterns,
            ..
        } if matches!(patterns.as_slice(), [Pattern::Object(_)])
    ));

    // A bare `$var` still parses to `Pattern::Var`, not a regression.
    let reduce_var = parse("reduce .[] as $x (0; . + $x)").unwrap();
    assert!(matches!(
        reduce_var,
        Expr::Reduce { ref patterns, .. }
            if matches!(patterns.as_slice(), [Pattern::Var(v)] if v == "x")
    ));
}

#[test]
fn test_comma_in_call_arguments() {
    // Builtin single-arg filter position: sort_by(.a,.b) (#155).
    assert_eq!(
        parse("sort_by(.a,.b)").unwrap(),
        Expr::Builtin(Builtin::SortBy(Box::new(Expr::Comma(vec![
            Expr::Field("a".into()),
            Expr::Field("b".into()),
        ]))))
    );

    // first(expr) with a comma-generator argument.
    assert_eq!(
        parse("first(1,2,3)").unwrap(),
        Expr::FirstExpr(Box::new(Expr::Comma(vec![
            Expr::Literal(Literal::number_literal("1".to_string())),
            Expr::Literal(Literal::number_literal("2".to_string())),
            Expr::Literal(Literal::number_literal("3".to_string())),
        ])))
    );

    // limit(n; expr) — the `expr` slot accepts comma.
    assert_eq!(
        parse("[limit(2;1,2,3,4)]").unwrap(),
        Expr::Array(Box::new(Expr::Limit {
            n: Box::new(Expr::Literal(Literal::number_literal("2".to_string()))),
            expr: Box::new(Expr::Comma(vec![
                Expr::Literal(Literal::number_literal("1".to_string())),
                Expr::Literal(Literal::number_literal("2".to_string())),
                Expr::Literal(Literal::number_literal("3".to_string())),
                Expr::Literal(Literal::number_literal("4".to_string())),
            ])),
        }))
    );

    // #2863: bare comma counts occupy one argument slot. Parentheses
    // preserve an explicit Paren node, but its child is the same count.
    for kw in ["limit", "skip", "nth"] {
        let bare = parse(&format!("{kw}(1,2; .)")).unwrap();
        let parenthesized = parse(&format!("{kw}((1,2); .)")).unwrap();
        let count = |expr: Expr| match expr {
            Expr::Limit { n, .. }
            | Expr::Builtin(Builtin::Skip(n, _) | Builtin::NthStream(n, _)) => *n,
            other => panic!("unexpected count expression: {other:?}"),
        };
        let bare_count = count(bare);
        assert_eq!(
            bare_count,
            Expr::Comma(vec![
                Expr::Literal(Literal::number_literal("1".to_string())),
                Expr::Literal(Literal::number_literal("2".to_string())),
            ]),
            "{kw}"
        );
        assert_eq!(
            count(parenthesized),
            Expr::Paren(Box::new(bare_count)),
            "{kw}"
        );
    }
    // #7474: a generator argument of `nth/1` is bound first, one value at a time.
    assert_eq!(
        parse("nth(1,2)").unwrap(),
        Expr::As {
            expr: Box::new(Expr::Comma(vec![
                Expr::Literal(Literal::number_literal("1".to_string())),
                Expr::Literal(Literal::number_literal("2".to_string())),
            ])),
            var: VALUE_ARG_VAR.to_string(),
            body: Box::new(Expr::Builtin(Builtin::Nth(Box::new(Expr::Var(
                VALUE_ARG_VAR.to_string()
            ))))),
        }
    );

    // User-defined single-parameter function called with a comma
    // argument: def f(x): x; f(1,2).
    assert!(parse("def f(x): x; f(1,2)").is_ok());

    // Namespaced call argument position.
    assert!(parse("ns::f(1,2)").is_ok());
}

#[test]
fn test_pipe_operator() {
    assert_eq!(
        parse(". | .foo").unwrap(),
        Expr::Pipe(vec![Expr::Identity, Expr::Field("foo".into()),].into())
    );
}

#[test]
fn test_array_construction() {
    // Empty array
    let empty = parse("[]").unwrap();
    assert!(matches!(empty, Expr::Array(_)));

    // Array with elements
    let arr = parse("[.foo, .bar]").unwrap();
    match arr {
        Expr::Array(inner) => {
            assert!(matches!(*inner, Expr::Comma(_)));
        }
        _ => panic!("expected Array"),
    }

    // Array with iteration
    let iter_arr = parse("[.items[]]").unwrap();
    assert!(matches!(iter_arr, Expr::Array(_)));
}

#[test]
fn test_object_construction() {
    // Empty object
    let empty = parse("{}").unwrap();
    assert_eq!(empty, Expr::Object(vec![]));

    // Object with entries
    let obj = parse("{name: .name, age: .age}").unwrap();
    match obj {
        Expr::Object(entries) => {
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].key, ObjectKey::Literal("name".into()));
            assert_eq!(entries[1].key, ObjectKey::Literal("age".into()));
        }
        _ => panic!("expected Object"),
    }

    // Object shorthand
    let shorthand = parse("{foo, bar}").unwrap();
    match shorthand {
        Expr::Object(entries) => {
            assert_eq!(entries.len(), 2);
            assert_eq!(entries[0].key, ObjectKey::Literal("foo".into()));
            assert_eq!(entries[0].value, Expr::Field("foo".into()));
        }
        _ => panic!("expected Object"),
    }

    // Dynamic key
    let dynamic = parse("{(.key): .value}").unwrap();
    match dynamic {
        Expr::Object(entries) => {
            assert_eq!(entries.len(), 1);
            assert!(matches!(entries[0].key, ObjectKey::Expr(_)));
        }
        _ => panic!("expected Object"),
    }
}

/// #2677: an object *destructuring pattern*'s own key entry now accepts
/// the same `(EXPR)`/interpolated-string computed-key shapes object
/// *construction* already did (previous test) -- `PatternEntry.key`
/// widened from a plain `String` to `ObjectKey`. Parse-acceptance only:
/// evaluation of a computed pattern key still raises a dedicated "not
/// yet supported" error (see `tests/jq_cli_tests.rs`'s
/// `test_pattern_computed_key_parses_but_not_yet_evaluated_2677`) until
/// the rest of this issue's plan lands.
#[test]
fn test_object_pattern_computed_key_2677() {
    let parenthesized = parse(". as {(.key): $q} | $q").unwrap();
    match parenthesized {
        Expr::AsPattern { patterns, .. } => {
            let [Pattern::Object(entries)] = patterns.as_slice() else {
                panic!("expected a single Object pattern, got {patterns:?}");
            };
            assert_eq!(entries.len(), 1);
            assert!(matches!(entries[0].key, ObjectKey::Expr(_)));
            assert_eq!(entries[0].bind, None);
        }
        other => panic!("expected AsPattern, got {other:?}"),
    }

    let interpolated = parse(r#". as {"\(.k)": $q} | $q"#).unwrap();
    match interpolated {
        Expr::AsPattern { patterns, .. } => {
            let [Pattern::Object(entries)] = patterns.as_slice() else {
                panic!("expected a single Object pattern, got {patterns:?}");
            };
            assert!(matches!(entries[0].key, ObjectKey::Expr(_)));
        }
        other => panic!("expected AsPattern, got {other:?}"),
    }

    // A plain (non-interpolated) string key still parses as `Literal`,
    // unaffected by widening `key` to `ObjectKey`.
    let literal = parse(r#". as {"a": $q} | $q"#).unwrap();
    match literal {
        Expr::AsPattern { patterns, .. } => {
            let [Pattern::Object(entries)] = patterns.as_slice() else {
                panic!("expected a single Object pattern, got {patterns:?}");
            };
            assert_eq!(entries[0].key, ObjectKey::Literal("a".into()));
        }
        other => panic!("expected AsPattern, got {other:?}"),
    }

    // The `{$a}`/`{$a: P}` shorthands still key on the bound name
    // itself, always `Literal` -- never computed.
    let shorthand = parse(". as {$a} | $a").unwrap();
    match shorthand {
        Expr::AsPattern { patterns, .. } => {
            let [Pattern::Object(entries)] = patterns.as_slice() else {
                panic!("expected a single Object pattern, got {patterns:?}");
            };
            assert_eq!(entries[0].key, ObjectKey::Literal("a".into()));
            assert_eq!(entries[0].bind, None);
            assert_eq!(entries[0].pattern, Pattern::Var("a".into()));
        }
        other => panic!("expected AsPattern, got {other:?}"),
    }
}

/// #3018: a *constant* non-string computed pattern key is refused at
/// parse time the way jq 1.7.1's `check_object_key` refuses it — the
/// whole table below was captured against `/usr/bin/jq` 1.7.1 and
/// classified by exit path: compile-reject (exit 3, message), accept
/// (parses fine, awaited by runtime) or runtime (exit 5). The same fold
/// rules that classify a key also model jq's own `constant_fold`:
/// literals (non-negative numbers — a leading `-` is jq's always-computed
/// negation, so `(-1)`, `(-1-1)` and `(-2 * 5)` stay runtime), the ten
/// arithmetic/comparison binops, all-const arrays/objects including
/// `[]`/`{}`, and the `block_bind_referenced` def-drop.
#[test]
fn test_pattern_const_computed_key_folded_like_jq_3018() {
    // Compile-rejected: `Cannot use <kind> (<value>) as object key`.
    for (key, expected) in [
        ("{(1): $x}", "Cannot use number (1) as object key"),
        ("{(1+1): $x}", "Cannot use number (2) as object key"),
        ("{(5-10): $x}", "Cannot use number (-5) as object key"),
        ("{(1/2): $x}", "Cannot use number (0.5) as object key"),
        ("{(1%2): $x}", "Cannot use number (1) as object key"),
        (
            r#"{("a"=="a"): $x}"#,
            "Cannot use boolean (true) as object key",
        ),
        ("{(1>0): $x}", "Cannot use boolean (true) as object key"),
        ("{(null): $x}", "Cannot use null (null) as object key"),
        ("{([1+1]): $x}", "Cannot use array ([2]) as object key"),
        ("{([1,2]): $x}", "Cannot use array ([1,2]) as object key"),
        ("{([{}]): $x}", "Cannot use array ([{}]) as object key"),
        ("{([]): $x}", "Cannot use array ([]) as object key"),
        ("{({}): $x}", "Cannot use object ({}) as object key"),
        (
            r#"{( {"a":1} ) : $x}"#,
            "Cannot use object ({\"a\":1}) as object key",
        ),
        ("{(def g: 1; 1): $x}", "Cannot use number (1) as object key"),
        ("{((1+1)): $x}", "Cannot use number (2) as object key"),
        ("{(1-(1+1)): $x}", "Cannot use number (-1) as object key"),
    ] {
        let src = format!(". as {key} | .");
        let err = parse_program(&src).unwrap_err();
        assert_eq!(err.message, expected, "for key {key}");
    }

    // jq mode and yq mode share the pattern grammar (real yq has no
    // pattern keys at all, so yq needs `--jq-extensions` to reach it, #5433),
    // so both modes reject the same constants.
    let err = parse_program_with_mode_and_extensions(". as {(1): $x} | .", ParserMode::Yq, true)
        .unwrap_err();
    assert_eq!(err.message, "Cannot use number (1) as object key");
    let err = parse_program_with_mode(". as {(1): $x} | .", ParserMode::Yq).unwrap_err();
    assert!(err.message.contains("--jq-extensions"), "{}", err.message);
    // #5501: the pipe-of-a-constant rule reaches the yq-mode fold too.
    let err = parse_program_with_mode_and_extensions(". as {(1|.): $x} | .", ParserMode::Yq, true)
        .unwrap_err();
    assert_eq!(err.message, "Cannot use number (1) as object key");

    // Accept (parses for runtime evaluation): string constants and
    // genuinely computed keys -- a *string* const destructures by the
    // same folded key, so pretending it is constant changes nothing.
    for key in [
        r#"{("a"+"b"): $x}"#,
        r#"{("a" | tostring): $x}"#,
        "{(.k): $x}",
        "{$ENV: $x}",
        r#"{"\(.k)": $x}"#,
        "{(-1): $x}",
        "{(-1-1): $x}",
        "{(1 and 2): $x}",
        "{(def g: 1; g): $x}",
        "{(def g: 1; [g]): $x}",
        "{(1, 2): $x}",
    ] {
        assert!(
            parse_program(&format!(". as {key} | .")).is_ok(),
            "expected {key} to parse for runtime evaluation"
        );
    }
}

/// #5501: object *construction* refuses a constant non-string key at parse time in jq
/// mode, with the same folding as a pattern key; a key jq cannot fold, and every key in
/// yq mode (which stringifies a number), still parses for the evaluator to judge.
#[test]
fn test_object_construction_constant_key_is_a_compile_error_5501() {
    for (src, expected) in [
        ("{(0): 1}", "Cannot use number (0) as object key"),
        ("{a: 1, (1+1): 2}", "Cannot use number (2) as object key"),
        ("{(null): 1}", "Cannot use null (null) as object key"),
        ("{([1]): 1}", "Cannot use array ([1]) as object key"),
        ("{(1|.): 1}", "Cannot use number (1) as object key"),
        ("{(.|1): 1}", "Cannot use number (1) as object key"),
        ("{((.)|(1)|.): 1}", "Cannot use number (1) as object key"),
    ] {
        let err = parse_program(src).unwrap_err();
        assert_eq!(err.message, expected, "for {src}");
        assert!(
            parse_program_with_mode(src, ParserMode::Yq).is_ok(),
            "yq mode keeps {src} for the evaluator"
        );
    }
    for src in [
        r#"{("a"): 1}"#,
        r#"{("a"+"b"): 1}"#,
        "{(-1): 1}",
        "{(1, 2): 1}",
        "{(1|2): 1}",
        "{(.|.): 1}",
        "{(.k): 1}",
    ] {
        assert!(parse_program(src).is_ok(), "{src} is judged at run time");
    }
}

/// #2788: real jq's object-construction production alone accepts a
/// single trailing comma before the closing `}` -- `{a:1,}` parses
/// identically to `{a:1}`. Every trailing-comma shape here must parse
/// to the exact same `Expr` its comma-free equivalent does (jq mode
/// only; confirmed live that real yq rejects every one of them, `','
/// expects 2 args but there is 1`).
#[test]
#[allow(clippy::literal_string_with_formatting_args)]
fn test_object_construction_trailing_comma_2788() {
    for (with_comma, without_comma) in [
        ("{a:1,}", "{a:1}"),
        ("{a,}", "{a}"),
        (r#"{"a":1,}"#, r#"{"a":1}"#),
        ("{(.x):1,}", "{(.x):1}"),
        ("{a:1, }", "{a:1}"),
        ("{a:1,\n}", "{a:1}"),
    ] {
        assert_eq!(
            parse(with_comma).unwrap(),
            parse(without_comma).unwrap(),
            "`{with_comma}` should parse identically to `{without_comma}`"
        );
    }

    // A doubled comma still re-enters key parsing and hits the
    // existing error unchanged -- this fix only short-circuits a
    // single trailing comma, not "skip any run of commas".
    for src in ["{,}", "{a:1,,}", "{,a:1}"] {
        let err = parse(src).unwrap_err();
        assert!(
            err.to_string().contains("expected identifier"),
            "`{src}`: {err}"
        );
    }

    // yq mode: the same trailing comma stays rejected, matching real
    // yq (`',' expects 2 args but there is 1`) -- this extension is
    // jq-mode only.
    assert!(parse_with_mode(r#"{"a":1,}"#, ParserMode::Yq).is_err());
}

#[test]
fn test_literals() {
    assert_eq!(parse("null").unwrap(), Expr::Literal(Literal::Null));
    assert_eq!(parse("true").unwrap(), Expr::Literal(Literal::Bool(true)));
    assert_eq!(parse("false").unwrap(), Expr::Literal(Literal::Bool(false)));
    assert_eq!(
        parse("42").unwrap(),
        Expr::Literal(Literal::number_literal("42".to_string()))
    );
    assert_eq!(
        parse("-123").unwrap(),
        Expr::Literal(Literal::number_literal("-123".to_string()))
    );
    assert_eq!(
        parse("2.5").unwrap(),
        Expr::Literal(Literal::number_literal("2.5".to_string()))
    );
    assert_eq!(
        parse("\"hello\"").unwrap(),
        Expr::Literal(Literal::String("hello".into()))
    );
    assert_eq!(
        parse("\"hello\\nworld\"").unwrap(),
        Expr::Literal(Literal::String("hello\nworld".into()))
    );
}

#[test]
fn test_large_integer_literal_falls_back_to_float() {
    // A *positive* literal beyond i64 range degrades to a float like jq
    // (issue #166), but #1035 keeps the literal's own source spelling
    // rather than immediately collapsing it to a freshly-formatted f64
    // -- the value still *evaluates* as a float (see the
    // `from_number_literal` conversion), only the AST node's stored
    // text is unaffected here. A *negative* literal at the same
    // magnitude does not stay a bare `Literal` -- see
    // `test_negative_large_integer_literal_splits_or_folds_past_2_53_3044_3075`
    // -- since jq's own grammar always treats a leading `-` as unary
    // minus, computed, never a preserved literal (#3044).
    assert_eq!(
        parse("9999999999999999999").unwrap(),
        Expr::Literal(Literal::number_literal("9999999999999999999".to_string()))
    );
    // One past the boundary.
    assert_eq!(
        parse("9223372036854775808").unwrap(),
        Expr::Literal(Literal::number_literal("9223372036854775808".to_string()))
    );
    // Boundary value stays an exact integer.
    assert_eq!(
        parse("9223372036854775807").unwrap(),
        Expr::Literal(Literal::number_literal("9223372036854775807".to_string()))
    );
}

/// #7453: jq 1.8 keeps a negated literal a literal (jqlang/jq#3242), so
/// the jq parser folds a negative number to the literal as written at
/// every magnitude and spelling -- past `2^53`, past `i64`, a fraction, an
/// exponent -- where #1035/#3044/#3075 split or rounded it as jq 1.7.1
/// did. A zero negates to positive zero, keeping its spelling otherwise.
/// yq keeps the literal as written, `-0` included.
#[test]
fn test_negative_literal_is_the_literal_as_written_7453() {
    for src in [
        "-123",
        "-9007199254740993",
        "-869389897822472004",
        "-9223372036854775808",
        "-9223372036854775809",
        "-9999999999999999999",
        "-1.500",
        "-1e2",
        "-1E1000",
        "-1e-400",
    ] {
        assert_eq!(
            parse(src).unwrap(),
            Expr::Literal(Literal::number_literal(src.to_string())),
            "`{src}`"
        );
    }
    for (src, repr, folded) in [
        ("-0", NumberRepr::Int(0), "0"),
        ("-00", NumberRepr::Int(0), "0"),
        ("-0.0", NumberRepr::Float(0.0), "0.0"),
        ("-0e5", NumberRepr::Float(0.0), "0e5"),
    ] {
        assert_eq!(
            parse(src).unwrap(),
            Expr::Literal(Literal::NumberLiteral(repr, folded.to_string())),
            "`{src}`"
        );
    }
    // #9084: yq's lexer takes no exponent after `0` (`-0e5` is `-0` and then the text `e5`).
    assert_eq!(
        parse_with_mode("-0e5", ParserMode::Yq).unwrap_err().message,
        "lexer: invalid input text \"e5\""
    );
    for src in ["-0", "-0.0", "-1e5"] {
        assert_eq!(
            parse_with_mode(src, ParserMode::Yq).unwrap(),
            Expr::Literal(Literal::number_literal(src.to_string())),
            "yq `{src}`"
        );
    }
}

/// A bare exponent marker with no digits after it (`1e`) is not a
/// number Rust's own `f64`/`i64` parsers accept either -- confirmed
/// against jq 1.7.1, which also rejects it with a parse error.
#[test]
fn test_bare_exponent_marker_with_no_digits_is_a_parse_error() {
    assert!(parse("1e").is_err());
    assert!(parse("1e+").is_err());
}

#[test]
fn test_recursive_descent() {
    assert_eq!(parse("..").unwrap(), Expr::RecursiveDescent);
}

/// #5248: jq reads a bracket suffix straight after `..` as a postfix on the term, so it is
/// the same expression as `(..)[0]?`, `.. | .[0]?` and its other bracket forms.
#[test]
fn test_recursive_descent_takes_a_bracket_suffix_in_jq_mode_5248() {
    for suffix in ["[0]?", "[]?", "[\"a\"]?", "[1:]?", " [0]?", " .a?"] {
        let direct = parse(&format!("..{suffix}")).unwrap_or_else(|e| panic!("..{suffix}: {e}"));
        assert_ne!(direct, Expr::RecursiveDescent, "..{suffix}");
        let piped = parse(&format!("(..){}", suffix.trim_start())).unwrap();
        // Same suffix, same chain: only the head differs (a paren round trip vs the bare term).
        let (Expr::Pipe(a), Expr::Pipe(b)) = (&direct, &piped) else {
            panic!("..{suffix} did not parse as a postfix chain: {direct:?}");
        };
        assert_eq!(a[1..], b[1..], "..{suffix}");
    }
}

#[test]
fn test_parentheses() {
    let paren = parse("(.foo)").unwrap();
    match paren {
        Expr::Paren(inner) => {
            assert_eq!(*inner, Expr::Field("foo".into()));
        }
        _ => panic!("expected Paren"),
    }

    // Nested parentheses
    let nested = parse("((.foo))").unwrap();
    assert!(matches!(nested, Expr::Paren(_)));
}

#[test]
fn test_complex_expressions() {
    // Comma inside array
    let expr = parse("[.a, .b, .c]").unwrap();
    assert!(matches!(expr, Expr::Array(_)));

    // Pipe inside parentheses
    let expr = parse("(.foo | .bar)").unwrap();
    assert!(matches!(expr, Expr::Paren(_)));

    // Object with complex values
    let expr = parse("{items: [.a, .b]}").unwrap();
    assert!(matches!(expr, Expr::Object(_)));
}

#[test]
fn test_errors() {
    assert!(parse("").is_err());
    // Note: "foo" now parses as FuncCall{name:"foo", args:[]} - valid syntax for user functions
    assert!(parse(".[").is_err()); // unclosed bracket
    assert!(parse(".[1 2]").is_err()); // missing ']' after the key
    assert!(parse(".a.123").is_err()); // field starting with number
    assert!(matches!(parse(".123").unwrap(), Expr::Literal(_))); // a number, #5299
    assert!(parse("{").is_err()); // unclosed brace
    assert!(parse("[").is_err()); // unclosed bracket
    assert!(parse("\"unterminated").is_err()); // unterminated string
}

/// `ParseError`'s `Display` impl is what the CLI prints for every real
/// syntax error (`jq_runner.rs`'s `eprintln!("jq: compile error: {e}")`),
/// but nothing exercised it directly: the only source of a genuine parse
/// error in the golden corpus was #534's now-lifted restriction against
/// a comma in reduce/foreach/until/while's init/update/cond/extract
/// slots (`test_comma_accepted_in_reduce_foreach_until_while` above).
#[test]
fn test_parse_error_display_includes_position_and_message() {
    let err = parse(".[").unwrap_err();
    assert_eq!(
        err.to_string(),
        format!("parse error at position {}: {}", err.position, err.message)
    );
}

#[test]
fn test_arithmetic() {
    // Addition
    let expr = parse(".a + .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Arithmetic {
            op: ArithOp::Add,
            ..
        }
    ));

    // Subtraction
    let expr = parse(".a - .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Arithmetic {
            op: ArithOp::Sub,
            ..
        }
    ));

    // Multiplication
    let expr = parse(".a * .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Arithmetic {
            op: ArithOp::Mul(_),
            ..
        }
    ));

    // Division
    let expr = parse(".a / .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Arithmetic {
            op: ArithOp::Div,
            ..
        }
    ));

    // Modulo
    let expr = parse(".a % .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Arithmetic {
            op: ArithOp::Mod,
            ..
        }
    ));

    // Operator precedence: * before +
    let expr = parse(".a + .b * .c").unwrap();
    match expr {
        Expr::Arithmetic {
            op: ArithOp::Add,
            right,
            ..
        } => {
            assert!(matches!(
                *right,
                Expr::Arithmetic {
                    op: ArithOp::Mul(_),
                    ..
                }
            ));
        }
        _ => panic!("expected Add with Mul on right"),
    }

    // Literals
    let expr = parse("1 + 2").unwrap();
    assert!(matches!(
        expr,
        Expr::Arithmetic {
            op: ArithOp::Add,
            ..
        }
    ));
}

#[test]
fn test_comparison() {
    // Equality
    let expr = parse(".a == .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Compare {
            op: CompareOp::Eq,
            ..
        }
    ));

    // Inequality
    let expr = parse(".a != .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Compare {
            op: CompareOp::Ne,
            ..
        }
    ));

    // Less than
    let expr = parse(".a < .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Compare {
            op: CompareOp::Lt,
            ..
        }
    ));

    // Less than or equal
    let expr = parse(".a <= .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Compare {
            op: CompareOp::Le,
            ..
        }
    ));

    // Greater than
    let expr = parse(".a > .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Compare {
            op: CompareOp::Gt,
            ..
        }
    ));

    // Greater than or equal
    let expr = parse(".a >= .b").unwrap();
    assert!(matches!(
        expr,
        Expr::Compare {
            op: CompareOp::Ge,
            ..
        }
    ));
}

/// #5293: jq ranks `//` *looser* than the assignment operators (`%right "//"` before
/// `%nonassoc '=' ...` in `parser.y`) and yq ranks it tighter (42 against 40), so the same
/// text is two trees.
#[test]
fn alternative_against_assignment_follows_the_mode_5293() {
    fn is_assignment(expr: &Expr) -> bool {
        matches!(
            expr,
            Expr::Assign { .. }
                | Expr::Update { .. }
                | Expr::CompoundAssign { .. }
                | Expr::AlternativeAssign { .. }
        )
    }
    for source in [
        ".b = .a // 1",
        ".b |= .a // 1",
        ".b += .a // 1",
        ".b //= .a // 1",
    ] {
        // jq: `(assignment) // 1`.
        let jq = parse_with_mode(source, ParserMode::Jq).unwrap();
        assert!(
            matches!(&jq, Expr::Alternative(left, right)
                    if is_assignment(left) && matches!(right.as_ref(), Expr::Literal(_))),
            "jq: `{source}`: {jq:?}"
        );
        // yq: the assignment's value is the `//`. `//=` is jq's, so it needs the flag (#6981).
        let yq = parse_with_mode_and_extensions(source, ParserMode::Yq, true).unwrap();
        assert!(
            matches!(&yq, Expr::Assign { value, .. }
                    | Expr::CompoundAssign { value, .. }
                    | Expr::AlternativeAssign { value, .. }
                    | Expr::Update { filter: value, .. }
                    if matches!(value.as_ref(), Expr::Alternative(..))),
            "yq: `{source}`: {yq:?}"
        );
    }
    // The left side of an assignment stops before a `//` too, and a chain of `//` stays one.
    let jq = parse_with_mode(".a // .b = 1", ParserMode::Jq).unwrap();
    assert!(
        matches!(&jq, Expr::Alternative(_, right) if is_assignment(right)),
        "{jq:?}"
    );
    let jq = parse_with_mode(".a = 1 // 2 // 3", ParserMode::Jq).unwrap();
    assert!(
        matches!(&jq, Expr::Alternative(left, _) if matches!(left.as_ref(), Expr::Alternative(..))),
        "{jq:?}"
    );
    // `//=` is an assignment operator, not a `//`.
    let jq = parse_with_mode(".a //= 1 // 2", ParserMode::Jq).unwrap();
    assert!(
        matches!(&jq, Expr::Alternative(left, _) if matches!(left.as_ref(), Expr::AlternativeAssign { .. })),
        "{jq:?}"
    );
}

/// #6981: yq has no `/=`, `%=` or `//=` (it reads `/`, `%` or `//` with a missing operand and
/// stops), so yq mode refuses them unless `--jq-extensions` is on; jq mode always accepts
/// them. `+=`, `-=`, `*=` and `|=` are yq's own and need no flag.
#[test]
fn compound_assignments_yq_lacks_are_gated_6981() {
    for op in ["/=", "%=", "//="] {
        let source = format!(".a {op} 2");
        let err = parse_with_mode(&source, ParserMode::Yq)
            .expect_err("yq mode without the flag must refuse the operator");
        assert!(
            err.message
                .contains(&format!("\"{op}\" is not part of yq's syntax"))
                && err.message.contains("--jq-extensions"),
            "{op}: {err:?}"
        );
        assert_eq!(err.position, 3, "{op}: the error is at the operator");
        assert!(
            matches!(
                parse_with_mode_and_extensions(&source, ParserMode::Yq, true),
                Ok(Expr::CompoundAssign { .. } | Expr::AlternativeAssign { .. })
            ),
            "{op}: --jq-extensions accepts it"
        );
        assert!(
            parse_with_mode(&source, ParserMode::Jq).is_ok(),
            "{op}: jq mode accepts it"
        );
    }
    for op in ["+=", "-=", "*=", "|="] {
        let source = format!(".a {op} 2");
        assert!(
            parse_with_mode(&source, ParserMode::Yq).is_ok(),
            "{op}: yq's own operator needs no flag"
        );
    }
    // The operators as arithmetic are yq's, and so is `//`.
    for source in [".a / 2", ".a % 2", ".a // 2", ".a /2", ".a|=.//2"] {
        assert!(
            parse_with_mode(source, ParserMode::Yq).is_ok(),
            "{source}: arithmetic is not an assignment"
        );
    }
}

/// #5298: an interpolated or formatted string is an object key, and with no value it is
/// shorthand for indexing with itself -- when it is surely one value.
#[test]
fn interpolated_string_object_keys_5298() {
    let jq = |source: &str| parse_with_mode(source, ParserMode::Jq);
    let first_key_is_expr = |source: &str| matches!(jq(source), Ok(Expr::Object(entries)) if matches!(entries[0].key, ObjectKey::Expr(_)));
    let first_value_indexes_dot = |source: &str| {
        matches!(jq(source), Ok(Expr::Object(entries))
                if matches!(&entries[0].value, Expr::IndexExpr { target, .. } if **target == Expr::Identity))
    };
    for source in [
        r#"{"a\(1)": 2}"#,
        r#"{@base64 "x\(.k)": 2}"#,
        r#"{"a\(1,2)": 3}"#,
    ] {
        assert!(first_key_is_expr(source), "{source}");
    }
    for source in [
        r#"{"a\(1)"}"#,
        r#"{@base64 "x\(.k)"}"#,
        r#"{"p\(.a|tostring)\(.b + 1)"}"#,
        r#"{"a\((.a))\(-.b)"}"#,
        r#"{"q\n\"\\\(.a)"}"#,
    ] {
        assert!(first_key_is_expr(source), "{source}");
        assert!(first_value_indexes_dot(source), "{source}");
    }
    // A string that may yield several values still takes the shorthand (#5323): it is rebuilt
    // around a variable bound to the key's output, so the object is no `Expr::Object`.
    for source in [
        r#"{"a\(1,2)"}"#,
        r#"{"a\(.xs[])"}"#,
        r#"{"a\(empty)"}"#,
        r#"{"a\(foo)"}"#,
        r#"{b: 1, "a\(1,2)", c: 2}"#,
    ] {
        assert!(
            matches!(jq(source), Ok(Expr::Paren(inner)) if matches!(*inner, Expr::As { .. } | Expr::Pipe(_))),
            "{source}: {:?}",
            jq(source)
        );
    }
    // A bare format is no key, an unterminated string is still an error, and a plain string key
    // stays a literal one.
    assert!(jq("{@base64}").is_err());
    assert!(jq(r#"{"abc"#).is_err());
    assert!(matches!(
        jq(r#"{"a"}"#),
        Ok(Expr::Object(entries)) if matches!(&entries[0].key, ObjectKey::Literal(name) if name == "a")
    ));
}

#[test]
fn test_boolean_operators() {
    // AND
    let expr = parse(".a and .b").unwrap();
    assert!(matches!(expr, Expr::And(_, _)));

    // OR
    let expr = parse(".a or .b").unwrap();
    assert!(matches!(expr, Expr::Or(_, _)));

    // NOT
    let expr = parse("not").unwrap();
    assert!(matches!(expr, Expr::Not));

    // Chained: and before or
    let expr = parse(".a or .b and .c").unwrap();
    match expr {
        Expr::Or(_, right) => {
            assert!(matches!(*right, Expr::And(_, _)));
        }
        _ => panic!("expected Or with And on right"),
    }
}

#[test]
fn test_alternative() {
    let expr = parse(".foo // \"default\"").unwrap();
    assert!(matches!(expr, Expr::Alternative(_, _)));

    // Chained alternatives
    let expr = parse(".a // .b // .c").unwrap();
    match expr {
        Expr::Alternative(left, _) => {
            assert!(matches!(*left, Expr::Alternative(_, _)));
        }
        _ => panic!("expected nested Alternative"),
    }
}

#[test]
fn test_mixed_operators() {
    // Complex expression: comparison in alternative
    let expr = parse(".a > 0 // false").unwrap();
    assert!(matches!(expr, Expr::Alternative(_, _)));

    // Pipe with operators
    let expr = parse(".a | . + 1").unwrap();
    assert!(matches!(expr, Expr::Pipe(_)));

    // Boolean with comparison
    let expr = parse(".a > 0 and .b < 10").unwrap();
    assert!(matches!(expr, Expr::And(_, _)));
}

// Phase 3 tests: Conditionals and Control Flow

#[test]
fn test_if_then_else() {
    // Basic if-then-else
    let expr = parse("if .a then .b else .c end").unwrap();
    assert!(matches!(expr, Expr::If { .. }));

    // If with complex condition
    let expr = parse("if .x > 0 then \"positive\" else \"non-positive\" end").unwrap();
    match expr {
        Expr::If { cond, .. } => {
            assert!(matches!(
                *cond,
                Expr::Compare {
                    op: CompareOp::Gt,
                    ..
                }
            ));
        }
        _ => panic!("expected If"),
    }

    // Nested if
    let expr = parse("if .a then if .b then 1 else 2 end else 3 end").unwrap();
    match expr {
        Expr::If { then_branch, .. } => {
            assert!(matches!(*then_branch, Expr::If { .. }));
        }
        _ => panic!("expected If"),
    }
}

#[test]
fn test_if_elif() {
    // if-elif-else
    let expr = parse("if .a then 1 elif .b then 2 else 3 end").unwrap();
    match expr {
        Expr::If { else_branch, .. } => {
            // elif is desugared to nested if
            assert!(matches!(*else_branch, Expr::If { .. }));
        }
        _ => panic!("expected If"),
    }

    // Multiple elif
    let expr = parse("if .a then 1 elif .b then 2 elif .c then 3 else 4 end").unwrap();
    match expr {
        Expr::If { else_branch, .. } => match *else_branch {
            Expr::If { else_branch, .. } => {
                assert!(matches!(*else_branch, Expr::If { .. }));
            }
            _ => panic!("expected nested If"),
        },
        _ => panic!("expected If"),
    }
}

#[test]
fn test_if_no_else() {
    // if without else desugars to `else .`, per jq 1.7's own definition.
    let expr = parse("if .a then .b end").unwrap();
    match expr {
        Expr::If { else_branch, .. } => {
            assert!(matches!(*else_branch, Expr::Identity));
        }
        _ => panic!("expected If"),
    }
}

#[test]
fn test_try_catch() {
    // try with catch
    let expr = parse("try .foo catch \"default\"").unwrap();
    match expr {
        Expr::Try { catch, .. } => {
            assert!(catch.is_some());
        }
        _ => panic!("expected Try"),
    }

    // try without catch
    let expr = parse("try .foo").unwrap();
    match expr {
        Expr::Try { catch, .. } => {
            assert!(catch.is_none());
        }
        _ => panic!("expected Try"),
    }

    // try with complex expression
    let expr = parse("try .missing? catch null").unwrap();
    assert!(matches!(expr, Expr::Try { .. }));
}

#[test]
fn test_error() {
    // error without message
    let expr = parse("error").unwrap();
    match expr {
        Expr::Error(msg) => {
            assert!(msg.is_none());
        }
        _ => panic!("expected Error"),
    }

    // error with message
    let expr = parse("error(\"something went wrong\")").unwrap();
    match expr {
        Expr::Error(msg) => {
            assert!(msg.is_some());
        }
        _ => panic!("expected Error"),
    }

    // error with expression message
    let expr = parse("error(.message)").unwrap();
    match expr {
        Expr::Error(msg) => {
            assert!(msg.is_some());
        }
        _ => panic!("expected Error"),
    }
}

#[test]
fn test_control_flow_in_expressions() {
    // if in array construction
    let expr = parse("[if .a then 1 else 2 end]").unwrap();
    assert!(matches!(expr, Expr::Array(_)));

    // try in pipe
    let expr = parse(".foo | try . catch null").unwrap();
    assert!(matches!(expr, Expr::Pipe(_)));

    // if with arithmetic
    let expr = parse("if .x > 0 then .x * 2 else .x end").unwrap();
    assert!(matches!(expr, Expr::If { .. }));
}

#[test]
fn test_quoted_field_access() {
    // Basic quoted field access
    assert_eq!(parse(".\"my-key\"").unwrap(), Expr::Field("my-key".into()));
    assert_eq!(
        parse(".\"with spaces\"").unwrap(),
        Expr::Field("with spaces".into())
    );
    assert_eq!(
        parse(".\"special@chars!\"").unwrap(),
        Expr::Field("special@chars!".into())
    );

    // Empty string key
    assert_eq!(parse(".\"\"").unwrap(), Expr::Field(String::new()));

    // Quoted field in chained access
    assert_eq!(
        parse(".foo.\"bar-baz\"").unwrap(),
        Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar-baz".into()),].into())
    );

    // Multiple quoted fields chained
    assert_eq!(
        parse(".\"a-b\".\"c-d\"").unwrap(),
        Expr::Pipe(vec![Expr::Field("a-b".into()), Expr::Field("c-d".into()),].into())
    );

    // Mix of quoted and unquoted fields
    assert_eq!(
        parse(".foo.\"my-key\".bar").unwrap(),
        Expr::Pipe(
            vec![
                Expr::Field("foo".into()),
                Expr::Field("my-key".into()),
                Expr::Field("bar".into()),
            ]
            .into()
        )
    );
}

/// A constant key must still fold to the static chain element it always
/// produced, so the hot `.foo.bar[0]` path and every `Field`/`Index` match
/// site are untouched by #360.
///
/// #1088 changed what a float-spelled key *carries*, never whether it
/// folds: `.[1.0]` is still a static component, now with the spelling
/// `path()` has to report. An integer-spelled key is untouched -- there
/// is nothing to preserve, so its `key` stays `None`, and `.[0]`
/// staying `Expr::index(0)` is what keeps the hot path hot.
#[test]
fn test_index_key_constant_folding() {
    assert_eq!(parse(".[0]").unwrap(), Expr::index(0));
    assert_eq!(parse(".[-1]").unwrap(), Expr::index(-1));
    assert_eq!(
        parse(".[1.0]").unwrap(),
        Expr::Index {
            idx: 1,
            key: Some(NumberKey::Literal(1.0, "1.0".into())),
        }
    );
    // `1e0` is the same value spelled differently, and jq echoes the
    // spelling, so the two must not collapse onto one component.
    assert_eq!(
        parse(".[1e0]").unwrap(),
        Expr::Index {
            idx: 1,
            key: Some(NumberKey::Literal(1.0, "1e0".into())),
        }
    );
    assert_eq!(parse(".[\"a\"]").unwrap(), Expr::Field("a".into()));
    // Parenthesised constants fold too — `.[("a")]` is `.a`.
    assert_eq!(parse(".[(\"a\")]").unwrap(), Expr::Field("a".into()));
    assert_eq!(parse(".[ \"a\" ]").unwrap(), Expr::Field("a".into()));

    // A fractional index cannot be a static component (jq truncates it at
    // evaluation), so it stays dynamic.
    assert!(matches!(parse(".[1.7]").unwrap(), Expr::IndexExpr { .. }));
    // `null`/`true`/`{}` must reach the evaluator to produce jq's runtime
    // `Cannot index …`, so they must not fold into a parse error.
    for src in [".[null]", ".[true]", ".[{}]"] {
        assert!(
            matches!(parse(src).unwrap(), Expr::IndexExpr { .. }),
            "{src} should parse as a computed index"
        );
    }
}

/// #3044 review follow-up: `fold_index_key`'s `-1 * <literal>` arm used
/// to fold straight through to an exact `Expr::Index`/slice bound for
/// *any* `Int`-sourced magnitude, including one past
/// `jq_int_within_exact_f64_range` -- bypassing the rounding #3044 gave
/// every other spelling of a large negative literal (`arith_negate`,
/// and the parser's own `-1 * <literal>` split this same arm sees
/// through). `path(.[-869389897822472004])` stayed `[-869389897822472004]`
/// after #3044 landed elsewhere, where real jq (and every other
/// spelling in this crate) already gave `[-869389897822472000]`. A
/// magnitude within range (the common case, `.[-1]`) must keep folding
/// exactly, unaffected -- `test_index_key_constant_folding` above
/// already pins that.
#[test]
fn test_negative_index_and_slice_bound_past_2_53_fold_to_static_7453() {
    // #7453: jq 1.8 keeps `-869389897822472004` the literal, so its path
    // component keeps every digit (`path(.[-869389897822472004])` is
    // `[-869389897822472004]` in jq 1.8.2), and the index folds to the
    // static `Expr::Index` like any in-range one. #3044 kept it dynamic
    // to pick up jq 1.7.1's rounding.
    assert_eq!(
        parse(".[-869389897822472004]").unwrap(),
        Expr::index(-869389897822472004)
    );
    assert!(matches!(
        parse(".[-869389897822472004:]").unwrap(),
        Expr::Slice {
            start: Some(-869389897822472004),
            ..
        }
    ));
    assert!(matches!(
        parse(".[:-869389897822472004]").unwrap(),
        Expr::Slice {
            end: Some(-869389897822472004),
            ..
        }
    ));
    assert_eq!(
        parse(".[-9007199254740993]").unwrap(),
        Expr::index(-9007199254740993)
    );
}

/// Both slice bounds accept the same spellings.
///
/// Parsing only the first bound as an expression let `.[(1):3]` compile
/// while `.[1:(3)]` did not — an asymmetry with no grammar behind it, and
/// invisible unless a test writes the same constant on both sides.
#[test]
fn test_slice_bounds_accept_the_same_spellings() {
    let expected = Expr::slice(Some(1), Some(3));
    for src in [".[1:3]", ".[(1):3]", ".[1:(3)]"] {
        assert_eq!(parse(src).unwrap(), expected, "`{src}`");
    }
    // #1326: a float-spelled bound (even a whole-valued one) keeps its
    // own spelling in `path()` output, so it folds with that bound's
    // key populated -- only the unaffected bound stays `None`.
    assert_eq!(
        parse(".[1.0:3]").unwrap(),
        Expr::Slice {
            start: Some(1),
            end: Some(3),
            start_key: Some(SliceBoundKey::Number(NumberKey::Literal(1.0, "1.0".into()))),
            end_key: None,
        }
    );
    assert_eq!(
        parse(".[1:3.0]").unwrap(),
        Expr::Slice {
            start: Some(1),
            end: Some(3),
            start_key: None,
            end_key: Some(SliceBoundKey::Number(NumberKey::Literal(3.0, "3.0".into()))),
        }
    );

    // Open bounds too, including the negative that only the `[:n]` branch
    // ever sees.
    for (src, expected) in [
        (".[:-2]", (None, Some(-2))),
        (".[:(-2)]", (None, Some(-2))),
        (".[-2:]", (Some(-2), None)),
    ] {
        let (start, end) = expected;
        assert_eq!(parse(src).unwrap(), Expr::slice(start, end), "`{src}`");
    }

    // A bound that does not fold to a literal becomes `Expr::SliceExpr`
    // instead of a parse error (#499), on either side, and independently
    // of whether the other bound folds.
    assert_eq!(
        parse(".[$a:1]").unwrap(),
        Expr::slice_by(
            Expr::Identity,
            Some(Expr::Var("a".into())),
            Some(Expr::Literal(Literal::number_literal("1".to_string()))),
        )
    );
    assert_eq!(
        parse(".[1:$b]").unwrap(),
        Expr::slice_by(
            Expr::Identity,
            Some(Expr::Literal(Literal::number_literal("1".to_string()))),
            Some(Expr::Var("b".into())),
        )
    );
    assert_eq!(
        parse(".[:$b]").unwrap(),
        Expr::slice_by(Expr::Identity, None, Some(Expr::Var("b".into())))
    );
}

/// #8424: a literal `null` slice bound is an absent one in jq mode, seen through parens, so the
/// slice is the static `Expr::Slice` the absent spelling builds, not a runtime
/// `Expr::SliceExpr` (a dynamic path target). A bound that is not a literal stays a runtime
/// one, and so does every `null` bound in yq mode, whose lexer decides its own spellings.
#[test]
fn a_null_slice_bound_folds_to_an_absent_one_8424() {
    for (spelled, absent) in [
        (".[null:2]", ".[:2]"),
        (".[(null):2]", ".[:2]"),
        (".[1:null]", ".[1:]"),
        (".[null:-1]", ".[:-1]"),
        (".a[null:2]", ".a[:2]"),
        (".[null:2]?", ".[:2]?"),
    ] {
        assert_eq!(
            parse(spelled).unwrap(),
            parse(absent).unwrap(),
            "`{spelled}`"
        );
    }
    assert_eq!(parse(".[null:null]").unwrap(), Expr::slice(None, None));
    assert!(matches!(
        parse(".[null:$b]").unwrap(),
        Expr::SliceExpr {
            start: None,
            end: Some(_),
            ..
        }
    ));
    assert!(matches!(
        parse_with_mode(".[null:2]", ParserMode::Yq).unwrap(),
        Expr::SliceExpr { .. }
    ));
}

/// #1035: a negative float/exponent index or slice bound still folds to
/// the static `Expr::Index`/`Expr::Slice` fast path, not a runtime
/// `IndexExpr`/`DynamicSlice` -- the jq-mode negative-literal split
/// (`-1.0` -> `-1 * 1.0`) must not defeat `fold_index_key`'s constant
/// folding, which only sees through `Expr::Literal`/`Expr::Paren`
/// unless taught this specific `Arithmetic` shape too.
#[test]
fn test_1035_negative_float_index_and_slice_bound_still_fold_to_static() {
    // #7453: jq 1.8 keeps a negated literal a literal (jqlang/jq#3242),
    // so a negated key keeps its spelling like a positive one:
    // `path(.[-1.0])` is `[-1.0]` in jq 1.8.2 (`[-1]` in 1.7.1, #1088).
    assert_eq!(
        parse(".[-1.0]").unwrap(),
        Expr::Index {
            idx: -1,
            key: Some(NumberKey::Literal(-1.0, "-1.0".into())),
        }
    );
    assert_eq!(
        parse(".[-1e0]").unwrap(),
        Expr::Index {
            idx: -1,
            key: Some(NumberKey::Literal(-1.0, "-1e0".into())),
        }
    );
    // #1326: the slice-bound sibling of the index case above:
    // `path(.[-3.0:-1.0])` is `[{"start":-3.0,"end":-1.0}]` in jq 1.8.2.
    assert_eq!(
        parse(".[-3.0:-1.0]").unwrap(),
        Expr::Slice {
            start: Some(-3),
            end: Some(-1),
            start_key: Some(SliceBoundKey::Number(NumberKey::Literal(
                -3.0,
                "-3.0".into()
            ))),
            end_key: Some(SliceBoundKey::Number(NumberKey::Literal(
                -1.0,
                "-1.0".into()
            ))),
        }
    );
    // A non-integral negative float still can't fold -- same as the
    // positive case, it must go through the evaluator to truncate the
    // way jq does.
    assert!(matches!(parse(".[-1.5]").unwrap(), Expr::IndexExpr { .. }));
}

/// #1061: `i64::MAX as f64` rounds *up* to `2^63` (`i64::MAX` itself isn't
/// exactly representable as `f64`), so a `<=` bound let `.[2^63]` fold to
/// `Expr::index(i64::MAX)` -- silently one lower than what was written,
/// with no error or truncation notice. The fix must reject the whole
/// `[2^63, +inf)` range (both the nearest-representable spellings, since
/// `9223372036854775807.0` and `9223372036854775808.0` round to the same
/// `f64`) while still folding every value strictly below it, through both
/// the plain-float and the source-text-preserving `NumberLiteral` arms.
#[test]
fn test_1061_i64_max_boundary_no_longer_off_by_one() {
    assert!(matches!(
        parse(".[9223372036854775808.0]").unwrap(),
        Expr::IndexExpr { .. }
    ));
    // Same `f64` bit pattern as the value above (`i64::MAX` rounds up to
    // `2^63`), so it must be rejected too, not just the round-numbered
    // spelling.
    assert!(matches!(
        parse(".[9223372036854775807.0]").unwrap(),
        Expr::IndexExpr { .. }
    ));
    // Exponent-notation spelling goes through the `NumberLiteral` arm,
    // not the plain-`Float` arm -- both need the same fix.
    assert!(matches!(
        parse(".[9223372036854775808e0]").unwrap(),
        Expr::IndexExpr { .. }
    ));

    // A value strictly below the boundary still takes the fast path
    // (carrying a `key` since #1088 -- same `idx`, plus the spelling
    // `path()` reports).
    assert_eq!(
        parse(".[9223372036854774784.0]").unwrap(),
        Expr::Index {
            idx: 9223372036854774784,
            key: Some(NumberKey::Literal(
                9223372036854774784.0,
                "9223372036854774784.0".into()
            )),
        }
    );
    assert_eq!(
        parse(".[9223372036854774784e0]").unwrap(),
        Expr::Index {
            idx: 9223372036854774784,
            key: Some(NumberKey::Literal(
                9223372036854774784.0,
                "9223372036854774784e0".into()
            )),
        }
    );
}

/// #1061 (review follow-up): negating `fold_index_key(right)`'s result in
/// the `-1 * <literal>` desugar arm has no `i64::MIN` guard on its own --
/// `i64::MIN`'s magnitude (`2^63`) is one larger than `i64::MAX`'s, so
/// `-i64::MIN` overflows `i64`. That's reachable two ways: the intended
/// negative-float-literal spelling (`.[-9223372036854775808.0]`, whose
/// magnitude is a `NumberLiteral` that parses to exactly `i64::MAX as
/// f64`), and separately, unrelated to any float spelling at all, a bare
/// `Literal::Int(i64::MIN)` reaching this arm as `right` (ordinary jq
/// multiplication with a `Literal::Int(-1)` on the left -- reachable from
/// real source via a leading-zero integer like `-01`, since that spelling
/// fails JSON's number grammar and falls back to a bare `Literal::Int`
/// rather than the source-text-preserving `NumberLiteral`). Both must
/// fall through to a runtime `IndexExpr` instead of folding to a wrong
/// value (previously a silent two's-complement wrap in release builds,
/// or a debug-build panic).
#[test]
fn test_1061_negating_i64_min_does_not_overflow() {
    // #7453: `-9223372036854775808.0` is the literal `i64::MIN`, with no
    // negation left to overflow, so it folds to the static index.
    assert!(matches!(
        parse(".[-9223372036854775808.0]").unwrap(),
        Expr::Index { idx: i64::MIN, .. }
    ));
    assert!(matches!(
        parse(".[-9223372036854775808e0]").unwrap(),
        Expr::Index { idx: i64::MIN, .. }
    ));
    // The `right` operand need not come from the negative-literal split
    // at all -- any `-1 * <literal>` shape matches the same arm.
    assert!(matches!(
        parse(".[-01 * -9223372036854775808]").unwrap(),
        Expr::IndexExpr { .. }
    ));

    // Every other magnitude on this path still negates correctly --
    // one `f64` ULP below the boundary above, so distinct from it
    // (`9223372036854775807.0` isn't usable here: it rounds to the same
    // `f64` as `2^63` and collapses onto the boundary case rather than
    // testing a separate value). `test_1035_...` above already covers
    // the ordinary case through the intended desugar path (`.[-1.0]`
    // etc.), so this only needs the one large-but-safe magnitude.
    assert_eq!(
        parse(".[-9223372036854774784.0]").unwrap(),
        Expr::Index {
            idx: -9223372036854774784,
            key: Some(NumberKey::Literal(
                -9223372036854774784.0,
                "-9223372036854774784.0".into()
            )),
        }
    );
}

/// #1061: `finish_slice`'s bounds fold through `fold_slice_bound`, which
/// itself delegates to `fold_index_key` -- so a slice bound at either
/// boundary must inherit the same fix as a bare index, not just be
/// exercised at the index call site.
#[test]
fn test_1061_boundary_fix_applies_to_slice_bounds_too() {
    // A slice's upper bound at `2^63` can't fold, same as an index.
    assert!(matches!(
        parse(".[1:9223372036854775808.0]").unwrap(),
        Expr::SliceExpr { .. }
    ));
    // A slice's lower bound at `i64::MIN` is a literal since #7453, so
    // nothing is negated and it folds to the static slice, same as an
    // index.
    assert!(matches!(
        parse(".[-9223372036854775808.0:]").unwrap(),
        Expr::Slice {
            start: Some(i64::MIN),
            ..
        }
    ));
}

/// The nesting shape is what encodes jq's key scoping: every key in a
/// postfix chain is evaluated against the chain's input, which a flat
/// `Pipe` cannot express (it is also what an explicit `|` lowers to).
#[test]
fn test_dynamic_index_shapes() {
    assert_eq!(
        parse(".[$k]").unwrap(),
        Expr::index_by(Expr::Identity, Expr::Var("k".into()))
    );

    // `.a[.k]`: the key hangs off the node, not off `.a`.
    assert_eq!(
        parse(".a[.k]").unwrap(),
        Expr::index_by(Expr::Field("a".into()), Expr::Field("k".into()))
    );

    // `.[.k][.k]` nests, so both keys see the same input.
    assert_eq!(
        parse(".[.k][.k]").unwrap(),
        Expr::index_by(
            Expr::index_by(Expr::Identity, Expr::Field("k".into())),
            Expr::Field("k".into())
        )
    );

    // `.a[.k].b[.j]`: the second target is the whole chain so far.
    assert_eq!(
        parse(".a[.k].b[.j]").unwrap(),
        Expr::index_by(
            Expr::Pipe(
                vec![
                    Expr::index_by(Expr::Field("a".into()), Expr::Field("k".into())),
                    Expr::Field("b".into()),
                ]
                .into()
            ),
            Expr::Field("j".into())
        )
    );

    // Bracket contents parse at comma precedence (#155).
    assert_eq!(
        parse(".[1,2]").unwrap(),
        Expr::index_by(
            Expr::Identity,
            Expr::Comma(vec![
                Expr::Literal(Literal::number_literal("1".to_string())),
                Expr::Literal(Literal::number_literal("2".to_string())),
            ])
        )
    );

    // `?` wraps the whole node, not the key.
    assert_eq!(
        parse(".[$k]?").unwrap(),
        Expr::index_by(Expr::Identity, Expr::Var("k".into())).optional()
    );
}

/// Same nesting shape as `test_dynamic_index_shapes`, for slice bounds
/// that don't fold to a literal (#499): `SliceExpr` carries its own
/// `target` for the same reason `IndexExpr` does — a bound is evaluated
/// against the chain's input, not against the target's output.
#[test]
fn test_dynamic_slice_shapes() {
    assert_eq!(
        parse(".[$a:$b]").unwrap(),
        Expr::slice_by(
            Expr::Identity,
            Some(Expr::Var("a".into())),
            Some(Expr::Var("b".into())),
        )
    );

    // `.a[.k1:.k2]`: the bounds hang off the node, not off `.a`.
    assert_eq!(
        parse(".a[.k1:.k2]").unwrap(),
        Expr::slice_by(
            Expr::Field("a".into()),
            Some(Expr::Field("k1".into())),
            Some(Expr::Field("k2".into())),
        )
    );

    // `.a[.k1:.k2].b[.j1:.j2]`: the second target is the whole chain so far.
    assert_eq!(
        parse(".a[.k1:.k2].b[.j1:.j2]").unwrap(),
        Expr::slice_by(
            Expr::Pipe(
                vec![
                    Expr::slice_by(
                        Expr::Field("a".into()),
                        Some(Expr::Field("k1".into())),
                        Some(Expr::Field("k2".into())),
                    ),
                    Expr::Field("b".into()),
                ]
                .into()
            ),
            Some(Expr::Field("j1".into())),
            Some(Expr::Field("j2".into())),
        )
    );

    // `?` wraps the whole node, not a bound.
    assert_eq!(
        parse(".[$a:$b]?").unwrap(),
        Expr::slice_by(
            Expr::Identity,
            Some(Expr::Var("a".into())),
            Some(Expr::Var("b".into())),
        )
        .optional()
    );

    // A dynamic bound composes with an `IndexExpr` target and vice versa.
    assert_eq!(
        parse(".[.k][$a:$b]").unwrap(),
        Expr::slice_by(
            Expr::index_by(Expr::Identity, Expr::Field("k".into())),
            Some(Expr::Var("a".into())),
            Some(Expr::Var("b".into())),
        )
    );
}

/// `.a.[k]` — jq's older spelling, where a dot precedes the bracket — takes
/// a separate branch of the postfix loop from `.a[k]`. Both have to attach
/// the bracket to the chain the same way, or a computed key written with
/// the dot would silently read its key from `.a` instead of from the input.
#[test]
fn test_dot_before_bracket_matches_the_bare_bracket() {
    for (dotted, bare) in [
        (".a.[0]", ".a[0]"),
        (r#".a.["k"]"#, r#".a["k"]"#),
        (".a.[.k]", ".a[.k]"),
        (".a.[$k]?", ".a[$k]?"),
        (".a.[]", ".a[]"),
    ] {
        assert_eq!(
            parse(dotted).unwrap(),
            parse(bare).unwrap(),
            "`{dotted}` should parse identically to `{bare}`"
        );
    }
}

#[test]
fn test_bracket_string_notation() {
    // Basic bracket string notation
    assert_eq!(
        parse(".[\"my-key\"]").unwrap(),
        Expr::Field("my-key".into())
    );
    assert_eq!(
        parse(".[\"with spaces\"]").unwrap(),
        Expr::Field("with spaces".into())
    );

    // Empty string key
    assert_eq!(parse(".[\"\"]").unwrap(), Expr::Field(String::new()));

    // Bracket string in chained access
    assert_eq!(
        parse(".foo[\"bar-baz\"]").unwrap(),
        Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar-baz".into()),].into())
    );

    // Multiple bracket notations chained
    assert_eq!(
        parse(".[\"a-b\"][\"c-d\"]").unwrap(),
        Expr::Pipe(vec![Expr::Field("a-b".into()), Expr::Field("c-d".into()),].into())
    );

    // Mix of bracket and dot notation
    assert_eq!(
        parse(".foo[\"my-key\"].bar").unwrap(),
        Expr::Pipe(
            vec![
                Expr::Field("foo".into()),
                Expr::Field("my-key".into()),
                Expr::Field("bar".into()),
            ]
            .into()
        )
    );
}

#[test]
fn test_optional_quoted_field() {
    // Optional quoted field access
    assert_eq!(
        parse(".\"my-key\"?").unwrap(),
        Expr::Optional(Box::new(Expr::Field("my-key".into())))
    );

    // Optional bracket string notation
    assert_eq!(
        parse(".[\"my-key\"]?").unwrap(),
        Expr::Optional(Box::new(Expr::Field("my-key".into())))
    );
}

#[test]
fn test_yq_mode_kebab_case() {
    // In Yq mode, bare kebab-case identifiers are allowed
    assert_eq!(
        parse_with_mode(".my-key", ParserMode::Yq).unwrap(),
        Expr::Field("my-key".into())
    );
    assert_eq!(
        parse_with_mode(".foo-bar-baz", ParserMode::Yq).unwrap(),
        Expr::Field("foo-bar-baz".into())
    );

    // Chained kebab-case
    assert_eq!(
        parse_with_mode(".my-key.other-key", ParserMode::Yq).unwrap(),
        Expr::Pipe(
            vec![
                Expr::Field("my-key".into()),
                Expr::Field("other-key".into()),
            ]
            .into()
        )
    );

    // Mix of kebab-case and regular identifiers
    assert_eq!(
        parse_with_mode(".foo.my-key.bar", ParserMode::Yq).unwrap(),
        Expr::Pipe(
            vec![
                Expr::Field("foo".into()),
                Expr::Field("my-key".into()),
                Expr::Field("bar".into()),
            ]
            .into()
        )
    );

    // Kebab-case with array index
    assert_eq!(
        parse_with_mode(".my-key[0]", ParserMode::Yq).unwrap(),
        Expr::Pipe(vec![Expr::Field("my-key".into()), Expr::index(0),].into())
    );

    // Kebab-case with optional
    assert_eq!(
        parse_with_mode(".my-key?", ParserMode::Yq).unwrap(),
        Expr::Optional(Box::new(Expr::Field("my-key".into())))
    );
}

/// #2800: in yq mode `*` and a leading digit belong to an unquoted field name, so `.ab*`,
/// `.*`, `.*c`, `.a*2` and `.1` are keys (the pattern ones wildcard generators) where a spaced
/// `*` is a product; jq mode is unchanged.
#[test]
fn test_yq_bare_wildcard_and_digit_fields_2800() {
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
    let wildcard = |p: &str| Expr::index_by(Expr::Identity, Expr::yq_wildcard_keys(p));
    for (src, expected) in [
        (".ab*", wildcard("ab*")),
        (".*", wildcard("*")),
        (".*c", wildcard("*c")),
        (".a**", wildcard("a**")),
        (".a*b", wildcard("a*b")),
        (".a*2", wildcard("a*2")),
        (".1", Expr::Field("1".into())),
        (".12ab", Expr::Field("12ab".into())),
    ] {
        assert_eq!(yq(src), expected, "{src}");
    }
    // The optional marker still follows a wildcard name, and a gap still makes a product.
    assert_eq!(yq(".ab*?"), Expr::Optional(Box::new(wildcard("ab*"))));
    for src in [".a * 2", ".a *2", ". * 2", ".a *= 2"] {
        let parsed = yq(src);
        assert!(
            matches!(
                parsed,
                Expr::Arithmetic { .. } | Expr::Assign { .. } | Expr::CompoundAssign { .. }
            ),
            "{src} parses as {parsed:?}"
        );
    }
    // `.a*=2` is `.a* = 2`: the `=` ends the name.
    assert!(matches!(yq(".a*=2"), Expr::Assign { .. }));
    // jq mode keeps `*` an operator and has no digit-leading field: `.1` is the number
    // 0.1 (#5299), and after a term it is a syntax error.
    let jq = |s: &str| parse_with_mode(s, ParserMode::Jq);
    assert!(matches!(jq(".a*2").unwrap(), Expr::Arithmetic { .. }));
    assert!(matches!(jq(".1").unwrap(), Expr::Literal(_)));
    assert!(jq(".a.1").is_err());
}

/// #9256: a literal wildcard key in a bracket is a stage of its own, over what the bracket
/// indexes; jq mode keeps the string it was written as.
#[test]
fn test_yq_wildcard_bracket_is_a_stage_of_its_own_9256() {
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
    let wildcard = |p: &str| Expr::index_by(Expr::Identity, Expr::yq_wildcard_keys(p));
    let piped = |stage: Expr| Expr::Pipe(vec![Expr::Field("m".into()), stage].into());

    assert_eq!(yq(r#".m["a*"]"#), piped(wildcard("a*")));
    assert_eq!(yq(r#".m.["a*"]"#), piped(wildcard("a*")));
    assert_eq!(
        yq(r#".m["a*"]?"#),
        piped(Expr::Optional(Box::new(wildcard("a*"))))
    );
    assert_eq!(yq(r#".["a*"]"#), wildcard("a*"));
    assert_eq!(
        parse_with_mode(r#".m["a*"]"#, ParserMode::Jq).unwrap(),
        Expr::Pipe(vec![Expr::Field("m".into()), Expr::Field("a*".into())].into())
    );
}

/// #9270: a list of literal keys with a pattern in it is a stage of its own, each pattern as the
/// keys it matches; in a `del()` argument the pattern is marked as written in brackets.
#[test]
fn test_yq_wildcard_in_a_key_list_9270() {
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq).unwrap();
    let key = |k: &str| Expr::Literal(Literal::String(k.into()));
    let stage = |parts: Vec<Expr>| Expr::index_by(Expr::Identity, Expr::Comma(parts));
    let piped = |stage: Expr| Expr::Pipe(vec![Expr::Field("m".into()), stage].into());

    let list = stage(vec![Expr::yq_wildcard_keys("a*"), key("b")]);
    assert_eq!(yq(r#".m["a*", "b"]"#), piped(list.clone()));
    assert_eq!(yq(r#".["a*", "b"]"#), list);
    assert_eq!(
        yq(r#"del(.m["a*"])"#),
        Expr::Builtin(Builtin::Del(Box::new(piped(Expr::index_by(
            Expr::Identity,
            Expr::yq_bracket_wildcard_keys("a*")
        )))))
    );
    assert_eq!(
        yq("del(.m.a*)"),
        Expr::Builtin(Builtin::Del(Box::new(piped(Expr::index_by(
            Expr::Identity,
            Expr::yq_wildcard_keys("a*")
        )))))
    );
    // No pattern, or a key that is not a literal: the computed key it was.
    for unchanged in [r#".m["a", "b"]"#, r#".m["a*", .k]"#] {
        assert!(
            matches!(yq(unchanged), Expr::IndexExpr { key, .. } if !key.is_yq_wildcard_key()),
            "{unchanged}"
        );
    }
}

/// #7193: a pattern after a key it matches reads the key that one creates; after keys that decide
/// nothing about it, it is the pattern alone.
#[test]
fn test_yq_wildcard_after_a_key_it_matches_7193() {
    let key_after = |s: &str| {
        let Expr::IndexExpr { key, .. } = parse_with_mode(s, ParserMode::Yq).unwrap() else {
            panic!("{s} is not an index");
        };
        assert!(key.is_yq_wildcard_key(), "{s}");
        let Expr::Comma(parts) = *key else {
            panic!("{s} has no list of keys");
        };
        parts.last().unwrap().clone()
    };
    for alone in [r#".["b", "a*"]"#, r#".["b*", "a*"]"#, r#".[1, "a*"]"#] {
        assert_eq!(key_after(alone), Expr::yq_wildcard_keys("a*"), "{alone}");
    }
    let after = |earlier: &[&str]| {
        let mut keys = Vec::new();
        for &name in earlier {
            crate::jq::eval::push_yq_earlier_value(&crate::jq::OwnedValue::string(name), &mut keys);
        }
        Expr::yq_wildcard_keys_after(&keys, "a*", false)
    };
    assert_ne!(after(&["ab"]), Expr::yq_wildcard_keys("a*"));
    assert_eq!(key_after(r#".["ab", "a*"]"#), after(&["ab"]));
    assert_eq!(key_after(r#".["b", "ab", "ab", "a*"]"#), after(&["ab"]));
    assert_eq!(after(&["ab"]).yq_wildcard_pattern(), Some("a*"));
    assert_eq!(key_after(r#".[1, "1", "*"]"#), key_after(r#".[1, "*"]"#));
}

#[test]
fn test_yq_merge_flags_non_assign() {
    // Plain `*` still parses with default (all-false) flags.
    assert_eq!(
        parse_with_mode(".a * .b", ParserMode::Yq).unwrap(),
        Expr::Arithmetic {
            op: ArithOp::Mul(MergeFlags::default()),
            left: Box::new(Expr::Field("a".into())),
            right: Box::new(Expr::Field("b".into())),
            settle: ArithSettleMemo::default(),
        }
    );

    // Single flags.
    let cases: &[(&str, MergeFlags)] = &[
        (
            "*+",
            MergeFlags {
                append_arrays: true,
                ..Default::default()
            },
        ),
        (
            "*?",
            MergeFlags {
                only_existing: true,
                ..Default::default()
            },
        ),
        (
            "*n",
            MergeFlags {
                only_new: true,
                ..Default::default()
            },
        ),
        (
            "*d",
            MergeFlags {
                deep_merge_arrays: true,
                ..Default::default()
            },
        ),
        (
            "*c",
            MergeFlags {
                clobber_tags: true,
                ..Default::default()
            },
        ),
    ];
    for (op, expected_flags) in cases {
        let expr = parse_with_mode(&format!(".a {op} .b"), ParserMode::Yq).unwrap();
        assert_eq!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Mul(*expected_flags),
                left: Box::new(Expr::Field("a".into())),
                right: Box::new(Expr::Field("b".into())),
                settle: ArithSettleMemo::default(),
            },
            "parsing '.a {op} .b'"
        );
    }

    // Combined flags, and order/duplicates don't matter.
    let combined = MergeFlags {
        append_arrays: true,
        deep_merge_arrays: true,
        ..Default::default()
    };
    for op in ["*+d", "*d+", "*++dd"] {
        let expr = parse_with_mode(&format!(".a {op} .b"), ParserMode::Yq).unwrap();
        assert_eq!(
            expr,
            Expr::Arithmetic {
                op: ArithOp::Mul(combined),
                left: Box::new(Expr::Field("a".into())),
                right: Box::new(Expr::Field("b".into())),
                settle: ArithSettleMemo::default(),
            },
            "parsing '.a {op} .b'"
        );
    }

    // All five flags combined.
    let expr = parse_with_mode(".a *+?ndc .b", ParserMode::Yq).unwrap();
    assert_eq!(
        expr,
        Expr::Arithmetic {
            op: ArithOp::Mul(MergeFlags {
                append_arrays: true,
                only_existing: true,
                only_new: true,
                deep_merge_arrays: true,
                clobber_tags: true,
            }),
            left: Box::new(Expr::Field("a".into())),
            right: Box::new(Expr::Field("b".into())),
            settle: ArithSettleMemo::default(),
        }
    );
}

#[test]
fn test_yq_merge_flags_assign() {
    // Plain `*=` still parses with default (all-false) flags.
    assert_eq!(
        parse_with_mode(".a *= .b", ParserMode::Yq).unwrap(),
        Expr::CompoundAssign {
            op: AssignOp::Mul(MergeFlags::default()),
            path: Box::new(Expr::Field("a".into())),
            value: Box::new(Expr::Field("b".into())),
        }
    );

    // Flags go after '=', e.g. `*=+`, `*=nd`, order/duplicates don't matter.
    let combined = MergeFlags {
        only_new: true,
        deep_merge_arrays: true,
        ..Default::default()
    };
    for op in ["*=nd", "*=dn", "*=nnd"] {
        let expr = parse_with_mode(&format!(".a {op} .b"), ParserMode::Yq).unwrap();
        assert_eq!(
            expr,
            Expr::CompoundAssign {
                op: AssignOp::Mul(combined),
                path: Box::new(Expr::Field("a".into())),
                value: Box::new(Expr::Field("b".into())),
            },
            "parsing '.a {op} .b'"
        );
    }

    // `*+=` (flags BEFORE '=') is NOT the assign spelling — real yq
    // doesn't recognize it either (it's a dyadic-operator arity error
    // there). We should at least fail to parse it as a merge-assign;
    // exact error text need not match real yq.
    assert!(parse_with_mode(".a *+= .b", ParserMode::Yq).is_err());
}

#[test]
fn test_yq_merge_flags_unknown_char_is_error() {
    // An unrecognized flag character is a lex/parse error, same as real yq.
    assert!(parse_with_mode(".a *=x .b", ParserMode::Yq).is_err());
    assert!(parse_with_mode(".a *x .b", ParserMode::Yq).is_err());
}

#[test]
fn test_jq_mode_rejects_merge_flags() {
    // Real jq has no merge-flag syntax at all — jq mode must not
    // recognize these tokens, regardless of what yq mode does. `+`
    // can't start an expression, so `.a *+ .b` stays a genuine parse
    // error.
    assert!(parse(".a *+ .b").is_err());
    // `.a *=n .b`, by contrast, is NOT a parse error in jq mode (#2237
    // review correction, verified live against jq 1.7.1): jq's own
    // grammar has no flag-scanning special case after `*=` at all, so
    // `n` simply starts an ordinary expression -- `.a *= (n.b)`, an
    // identifier call `n` with postfix field access `.b`. Real jq
    // parses this successfully too and only fails later, at name
    // resolution (`n/0 is not defined`) -- a stage this `parse()`
    // function doesn't perform. The pre-#2237 assertion here held only
    // because of the very postfix-chaining gap #2237's review found and
    // fixed (`n` parsed, but the trailing `.b` was left unconsumed,
    // failing the overall parse for an unrelated reason).
    assert!(parse(".a *=n .b").is_ok());

    // Plain `*`/`*=` still work in jq mode, with default (all-false) flags.
    assert_eq!(
        parse(".a * .b").unwrap(),
        Expr::Arithmetic {
            op: ArithOp::Mul(MergeFlags::default()),
            left: Box::new(Expr::Field("a".into())),
            right: Box::new(Expr::Field("b".into())),
            settle: ArithSettleMemo::default(),
        }
    );
    assert_eq!(
        parse(".a *= .b").unwrap(),
        Expr::CompoundAssign {
            op: AssignOp::Mul(MergeFlags::default()),
            path: Box::new(Expr::Field("a".into())),
            value: Box::new(Expr::Field("b".into())),
        }
    );
}

#[test]
fn test_yq_mode_keys_returns_document_order() {
    // In yq mode, `keys` returns document order (like yq), not sorted (like jq)
    // This matches yq's behavior where key order is preserved
    assert_eq!(
        parse_with_mode("keys", ParserMode::Yq).unwrap(),
        Expr::Builtin(Builtin::KeysUnsorted)
    );

    // In jq mode (default), `keys` returns sorted order
    assert_eq!(parse("keys").unwrap(), Expr::Builtin(Builtin::Keys));

    // keys_unsorted is available in both modes for explicit document order (yq mode: with the flag)
    assert_eq!(
        parse_with_mode_and_extensions("keys_unsorted", ParserMode::Yq, true).unwrap(),
        Expr::Builtin(Builtin::KeysUnsorted)
    );
    // yq has no `keys_unsorted` (#4808), so yq mode refuses it without the flag.
    assert!(parse_with_mode("keys_unsorted", ParserMode::Yq).is_err());
    assert_eq!(
        parse("keys_unsorted").unwrap(),
        Expr::Builtin(Builtin::KeysUnsorted)
    );
}

/// #5447: whitespace after a `.` ends the identity in jq mode (`. .a` is a suffix, `. a` is a
/// syntax error); yq mode keeps its own whitespace rules after a dot (#798, #4237).
#[test]
fn test_jq_whitespace_after_a_dot_is_not_part_of_the_next_token_5447() {
    for source in [
        ". .a",
        ". .\"a\"",
        ". .[\"a\"]",
        ".a . \"b\"",
        ". as $x | $x",
    ] {
        assert!(
            parse_with_mode(source, ParserMode::Jq).is_ok(),
            "jq mode must accept `{source}`"
        );
    }
    for source in [". a", ". true", ".a. b", ".a . b", ". .."] {
        assert!(
            parse_with_mode(source, ParserMode::Jq).is_err(),
            "jq mode must reject `{source}`"
        );
    }
    // yq's lexer ends the identity at the gap too (#5452), with or without the flag.
    for extensions in [false, true] {
        assert!(parse_with_mode_and_extensions(". a", ParserMode::Yq, extensions).is_err());
    }
}

/// #5444: yq's lexer has no `@text` or `@html` token and no bare `env` (it has `env(NAME)`),
/// so yq mode refuses them unless `--jq-extensions` is set. A format *name* is not a keyword,
/// so `every_parsed_keyword_is_classified_for_the_jq_extensions_gate_1887` cannot see one:
/// this pins each name the format parser accepts. jq mode accepts all of them.
#[test]
fn test_yq_format_names_and_bare_env_are_classified_for_the_gate_5444() {
    // yq's own formats, plus `@dsv`, which is wholly new syntax and stays unconditional.
    for source in [
        "@json",
        "@uri",
        "@csv",
        "@tsv",
        "@base64",
        "@base64d",
        "@sh",
        "@urid",
        "@yaml",
        "@props",
        r#"@dsv(",")"#,
        "env(HOME)",
        "strenv(HOME)",
    ] {
        assert!(
            parse_with_mode(source, ParserMode::Yq).is_ok(),
            "yq mode must accept `{source}` without the flag"
        );
    }
    for source in ["@text", "@html", "env", "env.HOME", "[env]"] {
        let err = parse_with_mode(source, ParserMode::Yq).unwrap_err();
        assert!(
            err.message.contains("is not part of yq's syntax"),
            "`{source}`: {}",
            err.message
        );
        assert!(
            parse_with_mode_and_extensions(source, ParserMode::Yq, true).is_ok(),
            "--jq-extensions must accept `{source}`"
        );
        assert!(
            parse_with_mode(source, ParserMode::Jq).is_ok(),
            "jq mode must accept `{source}`"
        );
    }
}

/// #1512: yq mode rejects jq-only builtins real yq's lexer lacks by
/// default, and `parse_program_with_mode_and_extensions(.., true)`
/// (the `--jq-extensions` CLI flag's parser-level counterpart) accepts
/// them. jq mode is unaffected either way -- it already accepts this
/// whole surface unconditionally, gate or no gate.
///
/// `input`/`inputs`/`input_line_number` (#1507) are deliberately *not*
/// in this list: unlike everything here, `--jq-extensions` never makes
/// them parse in yq mode -- see
/// `test_yq_input_builtins_rejected_in_yq_mode_regardless_of_extensions_1507`
/// below.
#[test]
fn test_yq_mode_rejects_jq_only_builtins_unless_jq_extensions_1512() {
    let cases: &[(&str, &str)] = &[
        ("IN", "IN(1)"),
        ("ltrimstr", r#"ltrimstr("a")"#),
        ("splits", r#"splits(",")"#),
        ("gsub", r#"gsub("a";"b")"#),
        ("scan", r#"scan("a")"#),
        ("tostream", "tostream"),
        ("transpose", "transpose"),
        ("fromstream", "fromstream(.)"),
        ("truncate_stream", "truncate_stream(.)"),
        ("getpath", "getpath([])"),
        ("leaf_paths", "leaf_paths"),
        ("paths", "paths"),
        ("isnan", "isnan"),
        ("infinite", "infinite"),
        ("debug", "debug"),
        ("isempty", "isempty(empty)"),
        ("limit", "limit(1; .)"),
        ("skip", "skip(1; .)"),
        ("asin", "0.5 | asin"),
        ("acosh", "1.5 | acosh"),
        ("abs", "(-1.5) | abs"),
        ("trunc", "1.5 | trunc"),
        ("isinfinite", "1 | isinfinite"),
        ("nan", "nan"),
        // #3042's libm family, one of each arity.
        ("cbrt", "8 | cbrt"),
        ("frexp", "8 | frexp"),
        ("significand", "8 | significand"),
        ("ldexp", "ldexp(3; 2)"),
        ("fmax", "fmax(1; 2)"),
        ("fma", "fma(2; 3; 4)"),
        // #2005: `any`/`all` are real yq tokens; only the predicate forms are jq's.
        ("any(f)", "any(. > 3)"),
        ("all(f)", "all(. > 0)"),
        ("any(f)", "any(.[]; . > 3)"),
        ("all(f)", "all(.[]; . > 0)"),
    ];

    for (name, filter) in cases {
        let rejected = parse_program_with_mode(filter, ParserMode::Yq);
        assert!(
            rejected.is_err(),
            "`{name}` should be rejected in yq mode by default, got: {rejected:?}"
        );
        let message = &rejected.unwrap_err().message;
        assert!(
            message.contains("--jq-extensions"),
            "`{name}`'s rejection message should mention --jq-extensions, got: {message}"
        );

        assert!(
            parse_program_with_mode_and_extensions(filter, ParserMode::Yq, true).is_ok(),
            "`{name}` should parse in yq mode once --jq-extensions is enabled"
        );

        assert!(
            parse_program_with_mode(filter, ParserMode::Jq).is_ok(),
            "`{name}` should parse in jq mode regardless of the yq-only gate"
        );
    }
}

/// #3966: `any_c(f)` / `all_c(f)` are yq's own predicate forms, so they parse in yq mode with
/// no `--jq-extensions` and keep their arguments as written (the second slot is the first
/// extra argument of `any_c(f; g)`), and jq mode, which has no such builtin, leaves them an
/// ordinary call. A name that merely starts with them is not them.
#[test]
fn test_yq_any_c_all_c_parse_in_yq_mode_only_3966() {
    let yq = |s: &str| parse_with_mode(s, ParserMode::Yq);
    for (filter, any, extra) in [
        ("any_c(. > 3)", true, false),
        ("all_c(. > 3)", false, false),
        ("any_c(.; .)", true, true),
        ("all_c(.; .; .)", false, true),
        ("any_c (. > 3)", true, false),
    ] {
        let parsed = yq(filter);
        assert!(
            matches!(&parsed, Ok(Expr::Builtin(Builtin::AnyC(_, e))) if any && e.is_some() == extra)
                || matches!(&parsed, Ok(Expr::Builtin(Builtin::AllC(_, e))) if !any && e.is_some() == extra),
            "{filter:?} should parse as the builtin with extra={extra}, got {parsed:?}"
        );
        assert!(
            !matches!(
                parse_with_mode(filter, ParserMode::Jq),
                Ok(Expr::Builtin(Builtin::AnyC(..) | Builtin::AllC(..)))
            ),
            "{filter:?} is not a jq builtin"
        );
    }
    assert!(yq("any_c").is_err(), "bare `any_c` needs its argument");
    // ...and an argument list that never closes is an error, with or without extra ones
    for open in ["any_c(. > 3", "all_c(. > 3; 1", "any_c(.; ."] {
        assert!(yq(open).is_err(), "{open:?} has no closing parenthesis");
    }
    assert!(
        !matches!(
            yq("any_cat(. > 3)"),
            Ok(Expr::Builtin(Builtin::AnyC(..) | Builtin::AllC(..)))
        ),
        "`any_cat` is a different name"
    );
}

/// #2683: real yq's lexer rejects `module`/`import`/`include`
/// (`invalid input text`, v4.53.3) and yq mode has no loader, so the
/// directive is a parse error there, with or without `--jq-extensions`.
/// jq mode keeps parsing all three, and `.import`/`{"include": 1}` stay
/// ordinary field names in both.
#[test]
fn test_yq_rejects_module_import_include_directives_2683() {
    for filter in [
        r#"include "m"; length"#,
        r#"import "m" as m; length"#,
        r#"import "m" as $d; length"#,
        r#"include "m" {search: "./"}; length"#,
        "module {}; length",
        r#"  include "m"; .a"#,
    ] {
        for extensions in [false, true] {
            let err = parse_program_with_mode_and_extensions(filter, ParserMode::Yq, extensions)
                .unwrap_err();
            assert!(
                err.message.contains("is not part of yq's syntax")
                    && err.message.contains("no module system"),
                "{filter:?} (extensions: {extensions}): {err:?}"
            );
        }
        assert!(
            parse_program_with_mode(filter, ParserMode::Jq).is_ok(),
            "jq mode keeps the directive: {filter:?}"
        );
    }
    for filter in [".import", ".include.module", r#"{"include": 1}"#] {
        assert!(
            parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
            "{filter:?} is a plain field name, not a directive"
        );
    }
}

/// #1890: in yq mode `-` followed by an identifier character continues the
/// identifier, so a name that merely starts with a keyword (`sin-approx`,
/// `length-of-thing`, `not-x`) is not that keyword; spaced or trailing
/// `-` stays subtraction, and jq mode never continues an identifier.
#[test]
fn test_yq_hyphenated_ident_is_not_a_keyword_prefix_1890() {
    // The call is to the hyphenated name, not to the `sin` builtin plus
    // a subtraction, and not the `--jq-extensions` gate on `sin`.
    for filter in [
        "def sin-approx: 99; sin-approx",
        "def length-of-thing: 1; length-of-thing",
        "def not-x: 99; not-x",
        "def if-x: 1; if-x",
        "def input-foo: 1; input-foo",
    ] {
        let program = parse_program_with_mode_and_extensions(filter, ParserMode::Yq, true)
            .unwrap_or_else(|e| panic!("{filter:?}: {e:?}"));
        let name = filter.split(':').next().unwrap().trim_start_matches("def ");
        let dump = format!("{:?}", program.expr);
        assert!(
            dump.contains(&format!("\"{name}\"")),
            "{filter:?} should call `{name}`: {dump}"
        );
    }
    // Without the flag the rejection is for `def`/the call, never for the
    // builtin whose spelling the identifier happens to start with.
    let err = parse_program_with_mode("def sin-approx: 99; sin-approx", ParserMode::Yq)
        .err()
        .map(|e| e.message);
    assert!(
        !err.as_deref().is_some_and(|m| m.contains("\"sin\"")),
        "{err:?}"
    );
    // Operators and structural words keep the plain boundary: yq answers
    // `true and-1` (and `or-1`) with `true`.
    for filter in ["true and-1", "true or-1", "true and -1"] {
        assert!(
            parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
            "{filter:?}"
        );
    }
    // Spaced and jq-mode `-` is still subtraction / a boundary.
    for filter in ["length - 1", ".a | length - 1"] {
        assert!(
            parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
            "{filter:?}"
        );
    }
    // A `-` straight before a digit is a negative number in yq's lexer, so after `length` it
    // is a second value, which yq refuses as `bad expression` (#7998).
    for filter in ["length -1", ".a | length -1"] {
        let err = parse_program_with_mode(filter, ParserMode::Yq).err();
        assert_eq!(
            err.map(|e| e.message).as_deref(),
            Some("bad expression, please check expression syntax"),
            "{filter:?}"
        );
    }
    let jq = parse_program_with_mode("length-1", ParserMode::Jq).unwrap();
    assert!(matches!(jq.expr, Expr::Arithmetic { .. }), "{:?}", jq.expr);
}

/// #2005: the `any`/`all` gate is on the *call*, read before its arguments, so what the
/// rejection says and where it points do not depend on what is inside the parentheses.
/// Bare `any`/`all` are real yq tokens and parse in yq mode with no flag.
#[test]
fn test_yq_any_all_gate_names_the_call_not_its_arguments_2005() {
    for (filter, position) in [
        ("any(any(. > 1))", 0),
        ("all(any(. > 1))", 0),
        ("any(min_by(.a))", 0),
        ("any(. > 3", 0),
        ("[1] | all(.[]; any)", 6),
    ] {
        let err = parse_program_with_mode(filter, ParserMode::Yq).unwrap_err();
        assert!(
            err.message.contains("is not part of yq's syntax") && err.position == position,
            "{filter:?}: {err:?}"
        );
        let name = if filter.contains("all(") && !filter.starts_with("any") {
            "\"all(f)\""
        } else {
            "\"any(f)\""
        };
        assert!(err.message.contains(name), "{filter:?}: {err:?}");
    }
    for filter in ["any", "all", "[.[] | any]", "any | not"] {
        assert!(
            parse_program_with_mode(filter, ParserMode::Yq).is_ok(),
            "bare form {filter:?} should parse in yq mode by default"
        );
    }
}

/// #1507: `input`/`inputs`/`input_line_number` are the one jq-only
/// class `--jq-extensions` does not unlock, unlike every name in
/// [`test_yq_mode_rejects_jq_only_builtins_unless_jq_extensions_1512`]
/// above. Routing them through that same flag-gated mechanism once
/// reopened #1507's own bug one layer down: passing the flag let the
/// keyword parse, so an *unreached* branch went right back to silently
/// succeeding, since `input_builtins_unsupported_in_yq_mode`
/// (`src/jq/eval.rs`) only fires when the builtin is actually
/// evaluated. Rejecting in the parser unconditionally, regardless of
/// the flag, closes that gap by construction.
#[test]
fn test_yq_input_builtins_rejected_in_yq_mode_regardless_of_extensions_1507() {
    for (name, filter) in [
        ("input", "input"),
        ("inputs", "inputs"),
        ("input_line_number", "input_line_number"),
    ] {
        for extensions in [false, true] {
            let rejected =
                parse_program_with_mode_and_extensions(filter, ParserMode::Yq, extensions);
            assert!(
                    rejected.is_err(),
                    "`{name}` should be rejected in yq mode (extensions={extensions}), got: {rejected:?}"
                );
            let message = &rejected.unwrap_err().message;
            assert!(
                    message.contains("not supported in yq mode"),
                    "`{name}`'s rejection message should say it's not supported in yq mode, got: {message}"
                );
            assert!(
                    !message.contains("--jq-extensions"),
                    "`{name}`'s rejection should not suggest --jq-extensions, since it never helps: {message}"
                );
        }

        assert!(
            parse_program_with_mode(filter, ParserMode::Jq).is_ok(),
            "`{name}` should still parse in jq mode"
        );
    }
}

#[test]
fn test_jq_mode_kebab_case_is_subtraction() {
    // In Jq mode (default), .foo-bar is parsed as .foo minus bar
    let expr = parse(".foo-bar").unwrap();
    match expr {
        Expr::Arithmetic {
            left, op, right, ..
        } => {
            assert_eq!(*left, Expr::Field("foo".into()));
            assert_eq!(op, ArithOp::Sub);
            // 'bar' is parsed as a bare identifier - FuncCall or Var
            match &*right {
                Expr::FuncCall { name, .. } => {
                    assert_eq!(name, "bar");
                }
                Expr::Var(name) => {
                    assert_eq!(name, "bar");
                }
                other => panic!("expected FuncCall or Var, got {other:?}"),
            }
        }
        _ => panic!("expected subtraction, got {expr:?}"),
    }
}

#[test]
fn test_comments() {
    // Inline comment at end
    assert_eq!(parse(".foo # comment").unwrap(), Expr::Field("foo".into()));

    // Comment on its own line
    assert_eq!(parse("# comment\n.foo").unwrap(), Expr::Field("foo".into()));

    // Multiple comments
    assert_eq!(
        parse("# first\n.foo # second").unwrap(),
        Expr::Field("foo".into())
    );

    // Comment between expressions
    assert_eq!(
        parse(".foo # get foo\n| .bar # then bar").unwrap(),
        Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),].into())
    );

    // Comment with special characters
    assert_eq!(
        parse(".foo # comment with $pecial ch@rs!").unwrap(),
        Expr::Field("foo".into())
    );

    // Empty comment
    assert_eq!(
        parse(".foo #\n| .bar").unwrap(),
        Expr::Pipe(vec![Expr::Field("foo".into()), Expr::Field("bar".into()),].into())
    );

    // Comment-only input should fail (no expression)
    assert!(parse("# just a comment").is_err());

    // Hash in string is not a comment
    assert_eq!(
        parse("\"hello # world\"").unwrap(),
        Expr::Literal(Literal::String("hello # world".into()))
    );
}

#[test]
fn test_parse_error_paths() {
    // #3357: an unknown @format is no longer a jq-mode parse error --
    // jq's own grammar defers that check to runtime. See
    // test_unknown_format_defers_to_runtime_in_jq_mode_3357 for the
    // full behavior; yq mode still rejects it here, with yq's lexer
    // error (#9098).
    assert_eq!(
        parse_with_mode("@foobar", ParserMode::Yq)
            .unwrap_err()
            .message,
        "lexer: invalid input text \"@foobar\""
    );
    // Invalid escape inside a string literal: jq's JSON decoder's message for the run (#7445).
    assert_eq!(
        parse(r#""\q""#).unwrap_err().message,
        "Invalid escape at line 1, column 4 (while parsing '\"\\q\"')"
    );
    // Unexpected character where an expression is expected.
    assert!(parse("%").is_err());
    // Array index/slice: expected ']' or ':'.
    assert!(parse(".[1 2]").is_err());
    // Object: expected ',' or '}'.
    assert!(parse("{a: 1 c: 2}").is_err());
    // Grouping: expected ')', found another char.
    assert!(parse("(.foo]").is_err());
    // Grouping: expected ')', found end of input.
    assert!(parse("(.foo").is_err());
}

#[test]
fn test_parse_number_exponent_sign() {
    // Exercises the optional +/- sign branch in exponent parsing.
    assert!(parse("1e+5").is_ok());
    assert!(parse("1e-5").is_ok());
}

/// A `Pattern` nested past `MAX_PATTERN_DEPTH` returns a clean
/// `ParseError` instead of overflowing the stack -- regression test for
/// #1240 (`. as {a: {a: {a: ...}}} | ...` reachable from query text
/// alone, no input document needed).
#[test]
fn test_pattern_depth_limit_returns_parse_error_not_overflow_1240() {
    let n = MAX_PATTERN_DEPTH + 10;
    let object_pattern = format!("{}$x{}", "{a: ".repeat(n), "}".repeat(n));
    let err = parse(&format!(". as {object_pattern} | $x"))
        .expect_err("over-depth object pattern must be a clean parse error");
    assert!(
        err.message.contains("depth limit"),
        "unexpected error: {}",
        err.message
    );

    let array_pattern = format!("{}$x{}", "[".repeat(n), "]".repeat(n));
    let err = parse(&format!(". as {array_pattern} | $x"))
        .expect_err("over-depth array pattern must be a clean parse error");
    assert!(
        err.message.contains("depth limit"),
        "unexpected error: {}",
        err.message
    );
}

/// Every prefix-recursive construct is capped, not just one (#1156).
///
/// Before this guard `parse()` aborted the process with SIGABRT --
/// before any evaluation ran -- on all of these. Each is buildable from
/// query text alone with no input document, so the crash was fully
/// within a client's control.
/// Runs the body on a thread with a stack big enough for
/// [`MAX_EXPR_DEPTH`] levels. Cargo's harness gives each test 2 MiB,
/// too small for the heaviest constructs at this limit -- see
/// [`MAX_EXPR_DEPTH`]'s own note. Pinning the stack here keeps these
/// tests measuring the guard rather than the harness -- both the
/// harness's 2 MiB and the CLI's own real evaluation-thread budget
/// (`EVAL_STACK_SIZE` in `src/bin/succinctly/main.rs`, 2 GiB in debug)
/// are far from this number either way, so it isn't meant to model
/// either one, just to comfortably clear a 256-ish-level unoptimized
/// recursive-descent parse. 32 MiB rather than #1156's original 8 MiB:
/// an unoptimized ARM64 frame for the same recursive-descent chain
/// measured larger than x86_64's, and 8 MiB aborted in CI (#798) even
/// though the identical query was comfortably within budget on x86_64.
fn with_parser_stack(f: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(f)
        .expect("spawn")
        .join()
        .expect("depth-guarded parse must not abort");
}

#[test]
fn test_expr_depth_limit_returns_parse_error_not_overflow_1156() {
    with_parser_stack(|| {
        let n = MAX_EXPR_DEPTH + 10;
        for (label, src) in [
            ("unary minus", format!("{}5", "-".repeat(n))),
            ("parens", format!("{}5{}", "(".repeat(n), ")".repeat(n))),
            ("try", format!("{}5", "try ".repeat(n))),
            ("array", format!("{}{}", "[".repeat(n), "]".repeat(n))),
            ("object", format!("{}5{}", "{a: ".repeat(n), "}".repeat(n))),
        ] {
            let err = parse(&src).expect_err("over-depth input must be a clean parse error");
            assert!(
                err.message.contains("depth limit"),
                "{label}: unexpected error: {}",
                err.message
            );
        }
    });
}

/// The same cap reaches chains built by *iteration*, not just recursion.
///
/// `parse_additive` and friends loop rather than recurse, so
/// `parse_primary`'s own counter never sees them -- but `1 + 1 + ... + 1`
/// still builds a chain-length-deep tree. Left unguarded it aborted at
/// 6206 terms in release and 596 in debug, so a guard that only covered
/// the recursive constructs would have been trivially bypassable.
#[test]
fn test_binary_chain_depth_limit_returns_parse_error_1156() {
    let n = MAX_EXPR_DEPTH + 10;
    for op in ["+", "*", "and", "or", "//"] {
        let src = vec!["1"; n].join(&format!(" {op} "));
        let err = parse(&src).expect_err("over-length binary chain must be a clean parse error");
        assert!(
            err.message.contains("depth limit"),
            "{op}: unexpected error: {}",
            err.message
        );
    }
}

#[test]
fn test_repeated_postfix_optional_3273() {
    for (filter, depth) in [
        ("length??", 2),
        ("length???", 3),
        ("(.a)??", 2),
        (".a???", 3),
        ("$__loc__??", 2),
        (".[0]???", 3),
        ("length ? ?", 2),
    ] {
        let mut expr = parse(filter).unwrap_or_else(|err| panic!("{filter}: {err}"));
        let mut actual_depth = 0;
        while let Expr::Optional(inner) = expr {
            actual_depth += 1;
            expr = *inner;
        }
        assert_eq!(actual_depth, depth, "{filter}");
    }

    for filter in ["length??", "(.x)??"] {
        assert!(parse_with_mode(filter, ParserMode::Yq).is_err(), "{filter}");
    }

    with_parser_stack(|| {
        let filter = format!(".{}", "?".repeat(MAX_EXPR_DEPTH + 10));
        let err = parse(&filter).expect_err("deep optional chain must be rejected");
        assert!(err.message.contains("depth limit"), "{err}");
    });
}

/// Control: `pipe` and `comma` build a flat `Vec`, not a nested tree, so
/// they must stay uncapped -- a long pipeline is ordinary jq, and
/// charging it against a nesting budget would be a real regression.
#[test]
fn test_flat_chains_are_not_charged_against_expr_depth_1156() {
    let n = MAX_EXPR_DEPTH * 4;
    parse(&vec![".a"; n].join(" | ")).expect("a long pipeline is not nesting");
    parse(&format!("[{}]", vec!["1"; n].join(", "))).expect("a long comma list is not nesting");
}

/// #2283: `parse_func_params`'s own malformed-syntax error, shared by
/// `parse_def_expr`/`parse_func_def_parts` -- pre-existing behavior
/// (unchanged by #2283) that had no direct test before the shared
/// helper's own review surfaced it as untested.
#[test]
fn test_func_params_malformed_separator_is_a_parse_error_2283() {
    let err = parse("def f(a b): a; f(1;2)").expect_err("missing separator must error");
    assert!(
        err.message
            .contains("expected ';' or ')' in parameter list"),
        "unexpected error: {}",
        err.message
    );
}

/// Control: just under the limit still parses, for the recursive and the
/// iterative shape alike.
#[test]
fn test_expr_depth_just_under_limit_still_parses_1156() {
    with_parser_stack(|| {
        let n = MAX_EXPR_DEPTH - 1;
        parse(&format!("{}5{}", "(".repeat(n), ")".repeat(n))).expect("under-limit parens parse");
        parse(&format!("{}5", "-".repeat(n))).expect("under-limit unary minus parses");
        parse(&vec!["1"; n].join(" + ")).expect("under-limit chain parses");
    });
}

/// #3397: a binding is recursion the depth counter does not see (its body
/// re-enters the ladder from `parse_operand`), so a chain of bindings is
/// bounded by the stack alone, exactly as it was when `parse_binding` took
/// them. Chains far past [`MAX_EXPR_DEPTH`] must still parse (jq accepts
/// a thousand), and bindings nested inside parentheses stay guarded
/// through the paren's own depth unit.
#[test]
fn test_binding_chains_parse_and_nested_bindings_stay_guarded_3397() {
    with_parser_stack(|| {
        parse(&format!("{}5", ". as $a | ".repeat(MAX_EXPR_DEPTH * 2)))
            .expect("chained bindings are not nesting");
        let n = MAX_EXPR_DEPTH + 10;
        let err = parse(&format!("{}5{}", "(1 as $a | ".repeat(n), ")".repeat(n)))
            .expect_err("over-limit parenthesised nesting is a parse error");
        assert!(
            err.message.contains("nesting exceeds depth limit"),
            "unexpected error: {}",
            err.message
        );
    });
}

/// #3397 review: a binding taken inside the unary-minus arm or a `catch`
/// handler runs its body inside that arm's own `parse_primary`, which
/// used to charge every link of `-T as $v | ...` / `try E catch T as $v
/// | ...` one depth unit, so a chain jq (and the pre-#3397 parser) accepts
/// at any length was refused from 256 links, and the nested spellings from
/// 128. The body is given the unit back, so the chain costs nothing and
/// the nested form costs what its brackets cost.
#[test]
fn test_binding_chains_through_minus_and_catch_are_not_depth_charged_3397() {
    with_parser_stack(|| {
        let links = MAX_EXPR_DEPTH * 2;
        for link in [
            "-1 as $a | ",
            "-. as $a | ",
            "2 * -1 as $a | ",
            "try 1 catch 1 as $a | ",
        ] {
            parse(&format!("{}1", link.repeat(links)))
                .unwrap_or_else(|e| panic!("`{link}` x{links} is a chain: {}", e.message));
        }
        let n = MAX_EXPR_DEPTH * 3 / 4;
        for (open, close) in [("[-1 as $a | ", "]"), ("(try 1 catch 1 as $a | ", ")")] {
            parse(&format!("{}1{}", open.repeat(n), close.repeat(n)))
                .unwrap_or_else(|e| panic!("`{open}` x{n}: {}", e.message));
            let over = MAX_EXPR_DEPTH + 10;
            let err = parse(&format!("{}1{}", open.repeat(over), close.repeat(over)))
                .expect_err("over-limit bracket nesting is still a parse error");
            assert!(
                err.message.contains("nesting exceeds depth limit"),
                "unexpected error: {}",
                err.message
            );
        }
    });
}

/// Control: a pattern nested just under the limit still parses fine --
/// the guard doesn't clip ordinary (if unusually deep) real-world usage.
#[test]
fn test_pattern_depth_just_under_limit_still_parses_1240() {
    let n = MAX_PATTERN_DEPTH - 1;
    let object_pattern = format!("{}$x{}", "{a: ".repeat(n), "}".repeat(n));
    assert!(parse(&format!(". as {object_pattern} | $x")).is_ok());
}

/// #2872: a pattern with more computed keys than
/// `MAX_PATTERN_COMPUTED_KEYS` is a clean parse error (every computed key
/// on a match path is one native frame of the demand-driven matcher);
/// just under the limit parses, an interpolated key counts as one, a
/// literal key never counts however wide the pattern, and the count is
/// per `?//` alternative.
#[test]
fn test_pattern_computed_key_limit_returns_parse_error_2872() {
    let keys = |n: usize| {
        (0..n)
            .map(|i| format!("(\"k{i}\"):$v{i}"))
            .collect::<Vec<_>>()
            .join(",")
    };
    let over = keys(MAX_PATTERN_COMPUTED_KEYS + 1);
    let err = parse(&format!(". as {{{over}}} | $v0")).unwrap_err();
    assert!(
        err.message.contains("computed keys"),
        "unexpected error: {}",
        err.message
    );
    let under = keys(MAX_PATTERN_COMPUTED_KEYS);
    assert!(parse(&format!(". as {{{under}}} | $v0")).is_ok());
    // Interpolated keys count; nesting counts; a second alternative
    // starts its own count.
    let interpolated = (0..=MAX_PATTERN_COMPUTED_KEYS)
        .map(|i| format!("\"\\(\"k{i}\")\":$v{i}"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(parse(&format!(". as {{{interpolated}}} | $v0")).is_err());
    let half = keys(MAX_PATTERN_COMPUTED_KEYS / 2 + 1);
    assert!(parse(&format!(". as {{a:{{{half}}}, b:{{{half}}}}} | $v0")).is_err());
    assert!(parse(&format!(". as {{{half}}} ?// {{{half}}} | $v0")).is_ok());
    // Literal keys are never counted: a pattern far wider than the cap
    // still parses.
    let literal = (0..MAX_PATTERN_COMPUTED_KEYS * 4)
        .map(|i| format!("k{i}:$v{i}"))
        .collect::<Vec<_>>()
        .join(",");
    assert!(parse(&format!(". as {{{literal}}} | $v0")).is_ok());
}

/// `Parser::new` (kept for tests and future use, per its own
/// `#[allow(dead_code)]`; `parse`/`parse_with_mode` both go through
/// `Parser::with_mode_and_extensions` instead) initializes
/// `pattern_depth` to `0` the same as `with_mode_and_extensions`, and a
/// parser built through it can still parse a pattern -- #1240's new
/// field didn't leave this alternate constructor broken.
#[test]
fn test_parser_new_initializes_pattern_depth_1240() {
    let mut parser = Parser::new(". as {$a} | $a");
    parser.parse_expr().expect("Parser::new must still parse");
}

/// #2975: `peek_str` computed its end offset as `self.pos + n`, assuming
/// every one of the next `n` bytes belongs to a single-byte character --
/// true for every ASCII operator spelling it's ever compared against,
/// but not for arbitrary input. A multi-byte character starting right
/// after a token landed that arithmetic mid-character and panicked on
/// the slice, rather than reporting the compile error real jq gives
/// this input (`.a（` -- U+FF08 FULLWIDTH LEFT PARENTHESIS, 3 bytes;
/// confirmed live against `/usr/bin/jq` 1.7.1 that every row here is a
/// compile error there too, exit 3). `parse` must return `Err`, never
/// panic, for any of these. `"-（"` is the bonus case: a *different*
/// `peek_str` call site (the unary-minus digit lookahead, `.chars()
/// .nth(1)` rather than an equality check) panicked on this same
/// arithmetic before the fix and is closed by the identical change,
/// found during review rather than in the issue's own repro.
#[test]
fn test_peek_str_does_not_panic_mid_multi_byte_character_2975() {
    for filter in [
        ".a（",
        ".a（）",
        "1（",
        "1｜（",
        ".a｜＝",
        ".a？（",
        ".a：（",
        "reduce（",
        "-（",
        "[]（",
        "\"x\"（",
    ] {
        assert!(
            parse(filter).is_err(),
            "`{filter}` should be a parse error, not a panic or a successful parse"
        );
    }
}

/// `peek_str` directly, isolating the fix from the rest of the parser:
/// every call site only ever compares the result against a short ASCII
/// literal, so a multi-byte character inside the requested window must
/// yield a shorter (but never out-of-bounds or panicking) slice that
/// simply can't equal that literal.
#[test]
fn test_peek_str_rounds_down_to_a_char_boundary_2975() {
    let parser = Parser::new(".a（");
    // `.a` is 2 ASCII bytes; `pos` starts at 0, so advance past them to
    // sit right before the 3-byte '（' the way the real parse does.
    let mut p = parser;
    p.pos = 2;
    assert_eq!(p.peek_str(1), "", "byte 0 of '（' alone is not a full char");
    assert_eq!(p.peek_str(2), "", "byte offset 2 lands mid-character");
    assert_eq!(p.peek_str(3), "（", "the full 3-byte character");
    assert_eq!(
        p.peek_str(10),
        "（",
        "requesting past the end still stops at the real end"
    );
}

/// #2984: the shared helper `peek_str` above and `error.rs`'s
/// `PreviewSink::truncate_to`/`write_str` all reduce to, directly --
/// the "test that call sites agree" the issue's own CLAUDE.md-cited
/// precedent (#106) calls for, so a future edit to one caller's
/// expectations can't silently drift from what the shared function
/// actually does.
#[test]
fn test_floor_char_boundary_2984() {
    let s = "aあb"; // 'a' (1 byte), 'あ' (3 bytes), 'b' (1 byte): boundaries at 0,1,4,5
    assert_eq!(floor_char_boundary(s, 5, 0), 5, "already on a boundary");
    assert_eq!(floor_char_boundary(s, 4, 0), 4, "already on a boundary");
    assert_eq!(
        floor_char_boundary(s, 3, 0),
        1,
        "mid-character, rounds down past it"
    );
    assert_eq!(
        floor_char_boundary(s, 2, 0),
        1,
        "mid-character, rounds down past it"
    );
    assert_eq!(floor_char_boundary(s, 1, 0), 1, "already on a boundary");
    assert_eq!(floor_char_boundary(s, 0, 0), 0, "already on a boundary");
    // `floor` must itself be a char boundary of `s` (the function's own
    // precondition, enforced by a `debug_assert!`) -- given that, the
    // descent can never need to go below it anyway: the only boundary
    // inside a multi-byte character's own byte span is its start, so a
    // `floor` at or below that start changes nothing about which
    // boundary is found. `peek_str`'s own `self.pos` is exactly this
    // kind of already-guaranteed boundary, passed through for the
    // loop's own bound rather than to change its answer.
    assert_eq!(
        floor_char_boundary(s, 3, 1),
        1,
        "floor=1 is itself a boundary here, so it agrees with the floor=0 case"
    );
}

#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "is not a char boundary")]
fn test_floor_char_boundary_rejects_a_non_boundary_floor_2984() {
    // Code review on #2984: a `floor` that isn't itself a char boundary
    // of `s` would make the loop stop early at a non-boundary index,
    // silently producing an invalid slice point. Every current call
    // site's `floor` is `0` or a parser cursor position, both boundaries
    // by construction, so this can't happen in practice today -- pins
    // the guard directly rather than needing a real repro.
    let _ = floor_char_boundary("あ", 2, 1);
}

/// #3316: `@fmt "lit\(E)lit"` desugars to the plain interpolation with
/// each `\(E)` rewritten to `E | @fmt`, jq's own `gen_format(E, fmt)`
/// rule. A literal with no interpolation returns unchanged (the format
/// never runs), and the whole thing is a Term like any other
/// format/string primary.
#[test]
fn test_format_prefixed_string_desugars_3316() {
    // `\(E)`'s inner expression parses the same whether it sits inside
    // a format-prefixed string or stands alone -- reuse that instead of
    // hand-constructing a `NumberLiteral`/`Slice` shape this test
    // doesn't otherwise need to know.
    let one = parse("1").unwrap();
    let x = parse(r#""x""#).unwrap();
    let y = parse(r#""y""#).unwrap();

    assert_eq!(
        parse(r#"@base64 "v=\(1)""#).unwrap(),
        Expr::StringInterpolation(vec![
            StringPart::Literal("v=".into()),
            StringPart::Expr(Box::new(Expr::Pipe(
                vec![one, Expr::Format(FormatType::Base64),].into()
            ))),
        ])
    );

    // No interpolation: a plain literal, format never applied.
    assert_eq!(
        parse(r#"@base64 "abc""#).unwrap(),
        Expr::Literal(Literal::String("abc".into()))
    );

    // Multiple `\(...)` slots each get their own format wrap.
    assert_eq!(
        parse(r#"@base64 "a\("x")b\("y")c""#).unwrap(),
        Expr::StringInterpolation(vec![
            StringPart::Literal("a".into()),
            StringPart::Expr(Box::new(Expr::Pipe(
                vec![x, Expr::Format(FormatType::Base64),].into()
            ))),
            StringPart::Literal("b".into()),
            StringPart::Expr(Box::new(Expr::Pipe(
                vec![y, Expr::Format(FormatType::Base64),].into()
            ))),
            StringPart::Literal("c".into()),
        ])
    );

    // No space between the format name and the string is also valid
    // (`@base64"x"`, confirmed live against jq 1.7.1).
    assert!(parse(r#"@base64"x""#).is_ok());

    // A Term: `as $v` binds the whole formatted-string expression.
    assert!(parse(r#"@base64 "v=\(1)" as $v | $v"#).is_ok());

    // Postfix applies to the result exactly the way it would to a
    // plain string -- compared against that known-working baseline
    // rather than a hand-guessed `Slice` shape.
    assert_eq!(
        parse(r#"@base64 "v"[0:1]"#).unwrap(),
        parse(r#""v"[0:1]"#).unwrap()
    );
}

/// #3369: when the interpolation slot's own expr is already a
/// multi-stage `Pipe` (`\(key|tostring)`), the format desugar appends
/// to that *same* flat `Vec` instead of nesting a fresh `Pipe` around
/// it -- `eval_path_context_pipe_owned` (#3362/#3373) only recognizes
/// `key`/`parent`/`parent(n)` as its own pipe's first element, so a
/// nested shape hid it one level too deep and silently dropped the
/// write instead of raising, unlike the bare (non-`Pipe`) slot case
/// just above, which was already flat and already correct.
#[test]
fn test_format_prefixed_string_flattens_pipe_slot_3369() {
    let key = Expr::Builtin(Builtin::Key);
    let tostring = Expr::Builtin(Builtin::ToString);

    assert_eq!(
        parse(r#"@base64 "\(key|tostring)""#).unwrap(),
        Expr::StringInterpolation(vec![StringPart::Expr(Box::new(Expr::Pipe(
            vec![
                key.clone(),
                tostring.clone(),
                Expr::Format(FormatType::Base64),
            ]
            .into()
        )))])
    );

    // A non-`Pipe` slot still gets the pre-existing 2-element wrap.
    assert_eq!(
        parse(r#"@base64 "\(key)""#).unwrap(),
        Expr::StringInterpolation(vec![StringPart::Expr(Box::new(Expr::Pipe(
            vec![key, Expr::Format(FormatType::Base64),].into()
        )))])
    );

    // A longer chain flattens all the way, not just the first two.
    assert_eq!(
        parse(r#"@base64 "\(key|tostring|length)""#).unwrap(),
        Expr::StringInterpolation(vec![StringPart::Expr(Box::new(Expr::Pipe(
            vec![
                Expr::Builtin(Builtin::Key),
                tostring,
                Expr::Builtin(Builtin::Length),
                Expr::Format(FormatType::Base64),
            ]
            .into()
        )))])
    );
}

/// yq's lexer rejects a format followed by a string outright, and this
/// issue leaves that unchanged -- only jq mode desugars.
#[test]
fn test_format_prefixed_string_still_rejected_in_yq_mode_3316() {
    assert!(parse_with_mode(r#"@base64 "v=\(1)""#, ParserMode::Yq).is_err());
    assert!(parse_with_mode(r#"@base64"x""#, ParserMode::Yq).is_err());
}

/// #7456: a format-prefixed string is a step after `.`, an object-pattern key and an import
/// path, desugaring to the same tree as the string with each interpolation formatted: a literal
/// is the field it names, an interpolation the computed key `."...\(E | @fmt)..."` reads.
#[test]
fn format_prefixed_string_is_a_path_step_pattern_key_and_import_path_7456() {
    let jq = |source: &str| parse_with_mode(source, ParserMode::Jq).unwrap();
    for (formatted, plain) in [
        (r#".@base64 "x""#, ".x"),
        (r#". @base64 "x""#, ".x"),
        (r#".@foo "x"?"#, ".x?"),
        (r#".a.@text "b".c"#, ".a.b.c"),
        (r#".a . @json "b""#, ".a.b"),
        (r#"$__loc__.@text "file""#, "$__loc__.file"),
        (r#".@base64 "\(1)""#, r#"."\(1 | @base64)""#),
        (r#".a.@json "k\(.n)"?"#, r#".a."k\(.n | @json)"?"#),
        (r#". as {@base64 "c": $c} | $c"#, r#". as {"c": $c} | $c"#),
        (
            r#". as {@uri "\(.k)": $c} | $c"#,
            r#". as {"\(.k | @uri)": $c} | $c"#,
        ),
    ] {
        assert_eq!(jq(formatted), jq(plain), "{formatted}");
    }
    let program = |source: &str| parse_program_with_mode(source, ParserMode::Jq).unwrap();
    assert_eq!(
        program(r#"import @text "m" as m; m::f"#),
        program(r#"import "m" as m; m::f"#)
    );
    assert_eq!(
        program(r#"include @base64 "m"; f"#),
        program(r#"include "m"; f"#)
    );
    // No string after the format: jq's `expecting QQSTRING_START`.
    for source in [
        ".@base64",
        ".@base64 1",
        "{@base64}",
        ". as {@base64: $c} | $c",
    ] {
        assert!(parse_with_mode(source, ParserMode::Jq).is_err(), "{source}");
    }
    // yq's lexer has no format-prefixed string anywhere, and `.@base64` is the key `@base64`.
    for source in [r#".@base64 "x""#, r#".a.@text "b""#] {
        assert!(parse_with_mode(source, ParserMode::Yq).is_err(), "{source}");
    }
    assert_eq!(
        parse_with_mode(".@base64", ParserMode::Yq).unwrap(),
        Expr::Field("@base64".into())
    );
}

/// #3357: jq's own grammar accepts any `@name` token at parse time and
/// defers the "is this a real format" check to when the format is
/// actually applied, so an unrecognized `@foo` compiles in jq mode --
/// unlike yq, whose lexer rejects it outright, which stays a parse
/// error here too.
#[test]
fn test_unknown_format_defers_to_runtime_in_jq_mode_3357() {
    assert_eq!(
        parse("@foo").unwrap(),
        Expr::Format(FormatType::Unknown("foo".into()))
    );

    // Format-prefixed string interpolation (#3316) composes with this:
    // the desugar wraps the unknown format the same way as any other.
    assert_eq!(
        parse(r#"@foo "v=\(1)""#).unwrap(),
        Expr::StringInterpolation(vec![
            StringPart::Literal("v=".into()),
            StringPart::Expr(Box::new(Expr::Pipe(
                vec![
                    parse("1").unwrap(),
                    Expr::Format(FormatType::Unknown("foo".into())),
                ]
                .into()
            ))),
        ])
    );

    // A no-interpolation literal never applies the format at all
    // (#3316's own rule), so an unknown name doesn't even matter here.
    assert_eq!(
        parse(r#"@foo "v""#).unwrap(),
        Expr::Literal(Literal::String("v".into()))
    );

    assert!(parse_with_mode("@foo", ParserMode::Yq).is_err());
}

/// #3357 review: the format-name scanner has no leading-character
/// restriction and accepts digits/underscores anywhere, matching jq
/// 1.7.1's own permissive format token exactly (`@1foo`, `@foo_bar`,
/// `@_foo`, `@_` all defer to runtime there, confirmed live) -- and a
/// bare `@` with nothing after it stays a compile-time error in both
/// tools (jq: `unexpected INVALID_CHARACTER`; exit 3 either way), since
/// there's no name to defer a judgement on at all.
#[test]
fn test_unknown_format_name_grammar_matches_jq_3357() {
    for name in ["foo_bar", "_foo", "1foo", "foo123", "Foo", "_"] {
        assert_eq!(
            parse(&format!("@{name}")).unwrap(),
            Expr::Format(FormatType::Unknown(name.into())),
            "@{name}"
        );
    }

    assert!(parse("@").is_err());
    assert!(parse_with_mode("@", ParserMode::Yq).is_err());
}

#[test]
fn test_question_alternative_token_only_in_patterns_3277() {
    for filter in [
        ".a ?// 1",
        ".a?//1",
        "(.a)?//1",
        ".[0]?//1",
        r#"."a"?//1"#,
        "path(.a?//1)",
        "[.a?//1]",
        ".a?//=1",
        ".a??//1",
        ".a ??// 1",
    ] {
        assert!(parse(filter).is_err(), "jq accepted {filter}");
    }
    for filter in [
        ".a? // 1",
        "[.[] as [$a] ?// $a | $a]",
        ". as $x?//$y | $x",
        "1 as $x ?// $y | 2",
        "reduce . as $x ?// [$x] (0; 1)",
    ] {
        assert!(parse(filter).is_ok(), "jq rejected {filter}");
    }
    // yq's distinct `?//` spellings are pinned below in #3370's test.
}

#[test]
fn test_try_body_generic_question_closes_catch_3277() {
    for filter in [
        "try (.a)? catch .",
        "try length? catch .",
        "try $__loc__? catch .",
        r#"try error("x")? catch ."#,
        "try .a? ? catch .",
        "try .a?? catch .",
        "try .[]?? catch .",
        r#"try "\(1)"? catch ."#,
        "try .. ? catch .",
        "try (try .a)? catch .",
        "try try length? catch .",
    ] {
        assert!(parse(filter).is_err(), "jq accepted {filter}");
    }
    for filter in [
        "try .a? catch .",
        "try .[0]? catch .",
        "try .[]? catch .",
        r#"try ."a"? catch ."#,
        "try .a?[0] catch .",
        "try .a[]? catch .",
        "try .a.b? catch .",
        "try (.a?) catch .",
        "try (.a)? | 1",
        "try -length? catch .",
        "try -(.a)? catch .",
        "try label $f | length? catch .",
        "try def f: 1; f? catch .",
        "try try .a? catch .",
        "try if true then 1 else 2 end catch .",
    ] {
        assert!(parse(filter).is_ok(), "jq rejected {filter}");
    }
}

#[test]
fn test_try_body_as_binding_and_catch_3371() {
    for filter in [
        "try .a as $x | length? catch .",
        "try .a as $x | .b as $y | ($x+$y) catch .",
        r#"try .a as $x | $x, 99 catch "c""#,
        r#"try .a as $x | (1/0)? catch "c""#,
        r#"try .a? as $x | $x catch "c""#,
        r#"try .a as $x | $x catch "e" | . + 1"#,
        r#"try (1/0) as $x | $x catch "caught""#,
    ] {
        assert!(parse(filter).is_ok(), "jq rejected {filter}");
    }
    // A bare `|`/`,` still never belongs to try's own un-parenthesized
    // body (unlike `as`, neither is a Term-level production in jq's
    // grammar) -- unchanged by this fix, confirmed still rejected.
    for filter in [
        "try .a | .+1 catch .",
        r#"try 5, 6 catch "caught""#,
        r#"try error("x")? as $z | $z catch "c""#,
        r#"try .a as $x | error("x")? as $y | $y catch "c""#,
    ] {
        assert!(parse(filter).is_err(), "jq accepted {filter}");
    }
}

/// Pinned yq v4.53.3 treats all but the final adjacent `?` as part
/// of an unquoted field name; jq retains its repeated optional grammar.
#[test]
fn test_yq_question_marks_in_unquoted_field_names_3356() {
    for (filter, name) in [
        (".x??", "x?"),
        (".x???", "x??"),
        (".x????", "x???"),
        (".x?y?", "x?y"),
        (".x?y??", "x?y?"),
        (".x?y-z?", "x?y-z"),
        (".x?-y?", "x?-y"),
        (".x?--y?", "x?--y"),
        (".x?-?", "x?-"),
        (".a.x??", "x?"),
    ] {
        let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
        let expected = Expr::Optional(Box::new(yq_field(name)));
        if filter.starts_with(".a.") {
            assert_eq!(
                expr,
                Expr::Pipe(vec![Expr::Field("a".into()), expected].into()),
                "{filter}"
            );
        } else {
            assert_eq!(expr, expected, "{filter}");
        }
    }
    assert_eq!(
        parse_with_mode(".x?y", ParserMode::Yq).unwrap(),
        yq_field("x?y")
    );
    assert_eq!(
        parse_with_mode(".x?1", ParserMode::Yq).unwrap(),
        yq_field("x?1")
    );
    assert_eq!(
        parse(".x??").unwrap(),
        Expr::Optional(Box::new(Expr::Optional(Box::new(Expr::Field("x".into())))))
    );
}

#[test]
fn test_yq_adjacent_question_slashes_are_field_names_3370() {
    for (filter, name) in [
        (".x?//1", "x?//1"),
        (".x??//1", "x??//1"),
        (".x?//true", "x?//true"),
        (".x//1", "x//1"),
    ] {
        assert_eq!(
            parse_with_mode(filter, ParserMode::Yq).unwrap(),
            yq_field(name),
            "{filter}"
        );
    }
    assert_eq!(
        parse_with_mode(".x?//1?", ParserMode::Yq).unwrap(),
        Expr::Optional(Box::new(yq_field("x?//1")))
    );
    for filter in [
        ".x ?// 1",
        ".x ??// 1",
        ".x ?",
        ".x\n?",
        ".a.x ?// 1",
        ".[0] ?",
        ".[\"x\"] ?",
        ".[0]\t?",
        ".a[0] ?",
    ] {
        assert!(
            parse_with_mode(filter, ParserMode::Yq).is_err(),
            "yq accepted {filter}"
        );
    }
    for filter in [".[0]?", ".[\"x\"]?", ".a[0]?"] {
        assert!(
            parse_with_mode(filter, ParserMode::Yq).is_ok(),
            "yq rejected {filter}"
        );
    }
    assert!(parse(".x?//1").is_err());
}

/// Real yq keeps a tab, carriage return, or nonbreaking space (U+00A0)
/// that follows the field stem as part of the unquoted field name
/// itself -- confirmed live against yq v4.53.3: `.x<TAB>?` on
/// `{"x\t":7}` prints `7`, not `null`. Unlike a literal space or
/// newline (#3370, still rejected below, unchanged), these three bytes
/// are never lexer separators in real yq's grammar.
#[test]
fn test_yq_field_name_keeps_tab_cr_nbsp_3377() {
    for (filter, name) in [
        (".x\t?", "x\t"),
        (".x\t", "x\t"),
        (".x\t\t?", "x\t\t"),
        (".x\r?", "x\r"),
        (".x\u{a0}?", "x\u{a0}"),
        (".a.x\t?", "x\t"),
    ] {
        let expr = parse_with_mode(filter, ParserMode::Yq).unwrap();
        if filter.ends_with('?') {
            let expected = Expr::Optional(Box::new(yq_field(name)));
            if filter.starts_with(".a.") {
                assert_eq!(
                    expr,
                    Expr::Pipe(vec![Expr::Field("a".into()), expected].into()),
                    "{filter:?}"
                );
            } else {
                assert_eq!(expr, expected, "{filter:?}");
            }
        } else {
            assert_eq!(expr, yq_field(name), "{filter:?}");
        }
    }
    // Unchanged from #3370: a literal space or newline still separates
    // the field from a trailing `?` rather than joining it.
    for filter in [".x ?", ".x\n?"] {
        assert!(
            parse_with_mode(filter, ParserMode::Yq).is_err(),
            "yq accepted {filter:?}"
        );
    }
}

#[test]
fn test_yq_rejects_generic_postfix_optional_3378() {
    for filter in [
        "(.x)?",
        "(.x)?//1",
        "length?",
        "1?",
        "true?",
        "select(false)?",
        "$x?",
        "(.?)?",
        ". ?",
        ".a. ?",
        ".a.\n?",
    ] {
        assert!(
            parse_with_mode(filter, ParserMode::Yq).is_err(),
            "yq accepted {filter}"
        );
    }

    assert_eq!(
        parse_with_mode(".?", ParserMode::Yq).unwrap(),
        Expr::Optional(Box::new(Expr::Field(String::new())))
    );
    assert_eq!(
        parse_with_mode(".??", ParserMode::Yq).unwrap(),
        Expr::Optional(Box::new(yq_field("?")))
    );
    for filter in [".x?", ".[0]?", ".\"x\"?", ".a.?"] {
        assert!(
            parse_with_mode(filter, ParserMode::Yq).is_ok(),
            "yq rejected {filter}"
        );
    }
    assert!(parse("(.x)?").is_ok());
    assert!(parse("length?").is_ok());
    assert!(parse_with_mode_and_extensions("(.x)?", ParserMode::Yq, true).is_ok());
    assert!(parse_with_mode_and_extensions("length?", ParserMode::Yq, true).is_ok());
    assert!(parse_with_mode_and_extensions(".x ?", ParserMode::Yq, true).is_ok());
    assert!(parse_with_mode_and_extensions(".[0] ?", ParserMode::Yq, true).is_ok());
    assert!(parse_with_mode_and_extensions(".a.x ?", ParserMode::Yq, true).is_ok());
}

/// #1887: every keyword the parser matches is classified for the `--jq-extensions` gate,
/// and the classification is checked against the parser's actual behaviour.
///
/// The gate (`reject_unless_jq_extensions`) is called by hand at each parse site, and a
/// jq-only name whose call was forgotten shipped ungated four times (#1650, #1714, #1837,
/// #1882). This test makes the next one fail CI: a keyword the parser starts matching has to
/// be added to one of the tables below (and so be looked up against the pinned `yq`, whose
/// lexer rejects the jq-only names with `invalid input text`), and a table entry that no
/// longer describes the parser fails too. The classification was captured by running every
/// keyword through `yq` v4.52/4.53 and through `succinctly yq` without `--jq-extensions`.
#[test]
fn every_parsed_keyword_is_classified_for_the_jq_extensions_gate_1887() {
    const GATE_MESSAGE: &str = "is not part of yq's syntax";

    /// yq's lexer rejects the name; `succinctly yq` refuses it without `--jq-extensions`.
    const GATED: &[&str] = &[
        "IN",
        "INDEX",
        "JOIN",
        "abs",
        "acos",
        "acosh",
        "add",
        "arrays",
        "ascii_downcase",
        "ascii_upcase",
        "asin",
        "asinh",
        "atan",
        "atan2",
        "atanh",
        "booleans",
        "break",
        "bsearch",
        "builtins",
        "ceil",
        "combinations",
        "cos",
        "cosh",
        "debug",
        "def",
        "empty",
        "endswith",
        "exp",
        "exp10",
        "exp2",
        "fabs",
        "finites",
        "floor",
        "foreach",
        "format",
        "fromdate",
        "fromdateiso8601",
        "fromjsonstream",
        "fromstream",
        "getpath",
        "gmtime",
        "gsub",
        "halt",
        "halt_error",
        "if",
        "implode",
        "import",
        "in",
        "include",
        "index",
        "indices",
        "infinite",
        "inside",
        "isarray",
        "isboolean",
        "isempty",
        "isfinite",
        "isinfinite",
        "isnan",
        "isnormal",
        "isnull",
        "isnumber",
        "isobject",
        "isstring",
        "isvalid",
        "iterables",
        "keys_unsorted",
        "label",
        "last",
        "leaf_paths",
        "limit",
        "localtime",
        "log",
        "log10",
        "log2",
        "ltrim",
        "ltrimstr",
        "max_by",
        "min_by",
        "mktime",
        "module",
        "modulemeta",
        "nan",
        "normals",
        "nth",
        "nulls",
        "numbers",
        "objects",
        "paths",
        "pow",
        "range",
        "recurse",
        "recurse_down",
        "reduce",
        "repeat",
        "rindex",
        "round",
        "rtrim",
        "rtrimstr",
        "scalars",
        "scan",
        "sin",
        "sinh",
        "skip",
        "splits",
        "sqrt",
        "startswith",
        "stderr",
        "strflocaltime",
        "strftime",
        "strings",
        "strptime",
        "tan",
        "tanh",
        "toboolean",
        "todate",
        "todateiso8601",
        "tojsonstream",
        "tostream",
        "transpose",
        "trunc",
        "truncate_stream",
        "try",
        "until",
        "utf8bytelength",
        "values",
        "walk",
        "while",
    ];
    /// yq has the name, but not this call form (`all(f)`, `any(f)`, `path(f)`, a bare `env`,
    /// `error` or `explode`); the form is gated.
    const GATED_BY_CALL_FORM: &[&str] = &["all", "any", "env", "error", "explode", "path"];
    /// Words that only continue a gated opener (`if` ... `then` ... `end`, `try` ... `catch`): each is
    /// listed with the opener that has to refuse first, since the word cannot start a filter of its own.
    const GATED_WITH_OPENER: &[(&str, &str, &str)] = &[
        ("catch", "try", "try . catch ."),
        ("elif", "if", "if . then . elif . then . end"),
        ("else", "if", "if . then . else . end"),
        ("end", "if", "if . then . end"),
        ("then", "if", "if . then . end"),
    ];
    /// yq accepts the name (a yq builtin, an operator word or core syntax).
    const YQ_NATIVE: &[&str] = &[
        "alias",
        "all_c",
        "anchor",
        "and",
        "any_c",
        "array_to_map",
        "as",
        "capture",
        "collect",
        "column",
        "contains",
        "del",
        "delpaths",
        "di",
        "document_index",
        "downcase",
        "envsubst",
        "eval",
        "false",
        "fi",
        "fileIndex",
        "file_index",
        "filename",
        "filter",
        "first",
        "flatten",
        "foot_comment",
        "format_datetime",
        "from_csv",
        "from_entries",
        "from_json",
        "from_props",
        "from_tsv",
        "from_unix",
        "from_xml",
        "from_yaml",
        "fromjson",
        "fromyaml",
        "group_by",
        "has",
        "head_comment",
        "is_key",
        "ireduce",
        "join",
        "key",
        "keys",
        "kind",
        "length",
        "line",
        "line_comment",
        "load",
        "load_base64",
        "load_props",
        "load_str",
        "load_xml",
        "map",
        "map_values",
        "match",
        "max",
        "min",
        "not",
        "now",
        "null",
        "omit",
        "or",
        "parent",
        "parents",
        "pick",
        "pivot",
        "ref",
        "reverse",
        "root",
        "select",
        "setpath",
        "shuffle",
        "sort",
        "sortKeys",
        "sort_by",
        "sort_keys",
        "split",
        "split_doc",
        "strenv",
        "style",
        "sub",
        "system",
        "tag",
        "test",
        "to_csv",
        "to_entries",
        "to_json",
        "to_number",
        "to_props",
        "to_string",
        "to_tsv",
        "to_unix",
        "to_xml",
        "to_yaml",
        "tojson",
        "tonumber",
        "tostring",
        "toyaml",
        "trim",
        "true",
        "type",
        "tz",
        "unique",
        "unique_by",
        "upcase",
        "with",
        "with_dtf",
        "with_entries",
    ];
    /// yq's lexer rejects the name and `succinctly yq` accepts or refuses it on purpose: position navigation is a documented succinctly extension, and the `input` family has its own unconditional refusal (#1507).
    const BY_DESIGN: &[&str] = &[
        "at_offset",
        "at_position",
        "input",
        "inputs",
        "input_line_number",
    ];

    let source = include_str!("../parser.rs");
    let production = &source[..source.rfind("#[cfg(test)]").unwrap()];
    let mut scanned = std::collections::BTreeSet::new();
    for call in ["matches_keyword(\"", "consume_keyword(\""] {
        for part in production.split(call).skip(1) {
            let name = part.split('"').next().unwrap();
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                scanned.insert(name.to_string());
            }
        }
    }
    let with_opener: Vec<&str> = GATED_WITH_OPENER.iter().map(|(name, _, _)| *name).collect();
    let tables: [(&str, &[&str]); 5] = [
        ("GATED", GATED),
        ("GATED_BY_CALL_FORM", GATED_BY_CALL_FORM),
        ("GATED_WITH_OPENER", &with_opener),
        ("YQ_NATIVE", YQ_NATIVE),
        ("BY_DESIGN", BY_DESIGN),
    ];
    let mut classified = std::collections::BTreeMap::new();
    for (table, names) in tables {
        for name in names {
            assert!(
                classified.insert(*name, table).is_none(),
                "`{name}` is in two tables"
            );
        }
    }
    for name in &scanned {
        assert!(
            classified.contains_key(name.as_str()),
            "the parser matches the keyword `{name}`, which is in no table: check it against \
                 the pinned yq (`yq '{name}(.)'` -> `lexer: invalid input text` means jq-only, so \
                 call `reject_unless_jq_extensions` and add it to GATED) and classify it"
        );
    }
    for name in classified.keys() {
        assert!(
            scanned.contains(*name),
            "`{name}` is in a table but the parser no longer matches it"
        );
    }

    // The tables describe the parser: a name is gated when any call form of it is refused.
    let is_gated = |name: &str| {
        [
            name.to_string(),
            format!("{name}(.)"),
            format!("{name}(.; .)"),
            format!("{name}(.; .; .)"),
            format!("{name} $x"),
            format!("{name} \"m\"; ."),
            format!("{name} {{}}; ."),
            format!("{name} \"m\" as m; ."),
            format!("{name} \"m\""),
        ]
        .iter()
        .any(|probe| {
            parse_program_with_mode_and_extensions(probe, ParserMode::Yq, false)
                .is_err_and(|e| e.to_string().contains(GATE_MESSAGE))
        })
    };
    for (table, names) in tables {
        let expect_gated = matches!(table, "GATED" | "GATED_BY_CALL_FORM");
        if table == "GATED_WITH_OPENER" {
            continue;
        }
        for name in names {
            assert_eq!(
                is_gated(name),
                expect_gated,
                "`{name}` is in {table}, but the parser {} it",
                if expect_gated {
                    "does not gate"
                } else {
                    "gates"
                }
            );
        }
    }

    // `def` is gated at two sites: the program's leading definitions and a `def` inside an
    // expression. The probes above only start with one, so pin the nested one on its own.
    for program in [". | def f: .; f", "(def f: .; f)"] {
        assert!(
            parse_program_with_mode_and_extensions(program, ParserMode::Yq, false)
                .is_err_and(|e| e.to_string().contains(GATE_MESSAGE)),
            "`{program}` is not refused without --jq-extensions"
        );
        assert!(
            parse_program_with_mode_and_extensions(program, ParserMode::Yq, true).is_ok(),
            "`{program}` does not parse with --jq-extensions"
        );
    }
    // #8472: inside a yq interpolation slot the gate refusal is deferred into the slot's
    // `Expr::Error` so it raises only when the string is evaluated (yq lexes slots lazily).
    let deferred =
        parse_program_with_mode_and_extensions("\"\\(def f: 1; f)\"", ParserMode::Yq, false)
            .expect("yq interpolation slot defers gate refusal to evaluation");
    match deferred.expr {
        Expr::StringInterpolation(parts) => match parts.as_slice() {
            [StringPart::Expr(inner)] => match inner.as_ref() {
                Expr::Error(Some(msg)) => match msg.as_ref() {
                    Expr::Literal(Literal::String(s)) => assert!(
                        s.contains(GATE_MESSAGE),
                        "deferred slot error did not carry gate message: {s:?}"
                    ),
                    other => panic!("expected literal gate message, got {other:?}"),
                },
                other => panic!("expected deferred Expr::Error, got {other:?}"),
            },
            other => panic!("expected single deferred slot, got {other:?}"),
        },
        other => panic!("expected StringInterpolation, got {other:?}"),
    }
    assert!(
        parse_program_with_mode_and_extensions("\"\\(def f: 1; f)\"", ParserMode::Yq, true).is_ok(),
        "`\"\\(def f: 1; f)\"` does not parse with --jq-extensions"
    );

    // A continuation word is reachable only through its opener, so the opener has to be gated
    // (and the full form has to parse once the flag is on, or the word is dead surface).
    for (word, opener, program) in GATED_WITH_OPENER {
        assert!(
            GATED.contains(opener),
            "`{word}` continues `{opener}`, which is not in GATED"
        );
        assert!(
            parse_program_with_mode_and_extensions(program, ParserMode::Yq, false)
                .is_err_and(|e| e.to_string().contains(GATE_MESSAGE)),
            "`{program}` (the `{word}` form) is not refused without --jq-extensions"
        );
        assert!(
            parse_program_with_mode_and_extensions(program, ParserMode::Yq, true).is_ok(),
            "`{program}` (the `{word}` form) does not parse with --jq-extensions"
        );
    }
}

/// #7676: the `_nwise` template binds `$n` with `as`, whose body the parser refuses at the
/// native-stack floor (#7475). A program that reaches the floor in its own parse reaches the
/// template there, and its refusal was a panic (`expect`), not the program's refusal: it is
/// parsed with the floor lifted. A program with nothing the floor checks before `_nwise`
/// stands for that one here, with no stack left.
#[cfg(feature = "std")]
#[test]
fn the_nwise_template_parses_at_the_native_stack_floor_7676() {
    for src in ["[1,2,3] | _nwise(2)", "[1,2,3] | _nwise(.; 2)"] {
        let at_floor = crate::jq::with_stack_budget(0, || parse(src));
        assert_eq!(at_floor, parse(src), "{src}");
    }
    // The program's own binding is still refused there.
    let refused = crate::jq::with_stack_budget(0, || parse("1 as $x | [1,2,3] | _nwise(2)"));
    assert_eq!(
        refused.map_err(|e| e.message),
        Err(String::from("memory exhausted"))
    );
}

/// #6684: `_nwise(n)` and `_nwise(a; n)` are expanded to jq's definitions at the call site, in
/// jq mode; any other arity, yq mode and a program that defines `_nwise` itself keep a plain
/// call (jq's own "not defined", yq's refusal, and the program's own def).
#[test]
fn nwise_expands_in_jq_mode_unless_the_program_defines_it_6684() {
    use super::super::walk::any_subexpr;
    let calls_nwise = |e: &Expr| {
        any_subexpr(
            e,
            &mut |x| matches!(x, Expr::FuncCall { name, .. } if name == "_nwise"),
        )
    };
    for src in [
        "[1,2,3] | _nwise(2)",
        "[1,2,3] | _nwise(.; 2)",
        "[1] | _nwise(1, 2)",
    ] {
        let expr = parse(src).unwrap();
        assert!(!calls_nwise(&expr), "{src}: expanded");
    }
    for src in [
        "_nwise",
        "_nwise(1; 2; 3)",
        "def _nwise($n): $n; _nwise(1)",
        "def _nwise(a; $n): a; _nwise(1; 2)",
    ] {
        let expr = parse(src).unwrap();
        assert!(calls_nwise(&expr), "{src}: kept");
    }
    let yq = parse_with_mode("_nwise(2)", ParserMode::Yq);
    assert!(
        yq.map_or(true, |e| calls_nwise(&e)),
        "yq mode: refused or kept"
    );
    // The argument is the call's own expression, evaluated outside the template: the
    // expansion holds it once, where jq binds `$n` to it.
    let expr = parse("_nwise($x)").unwrap();
    assert_eq!(
        format!("{expr:?}").matches("Var(\"x\")").count(),
        1,
        "{expr:?}"
    );
}

/// #5590: a def name, a call and a prescan agree that `a::b` is one name, in jq mode only.
#[test]
fn a_qualified_name_is_one_identifier_in_jq_mode_5590() {
    let names = collect_def_names("def length::x: 5; def a::b::c(p::q): 1; def d: 2;");
    assert!(names.contains("length::x") && names.contains("a::b::c") && names.contains("d"));
    assert!(
        !names.contains("length") && !names.contains("a") && !names.contains("a::b"),
        "{names:?}"
    );
    // A trailing `::` that is not followed by a name ends the identifier before it.
    assert!(collect_def_names("def a:: 1;").contains("a"));
    for program in ["def a::b: 1; a::b", "def a::b::c(x): x; a::b::c(1)"] {
        assert!(parse_program(program).is_ok(), "{program}");
    }
    for program in ["def a::: 1; 1", "def a:: 1; 1", "a::b::"] {
        assert!(parse_program(program).is_err(), "{program}");
    }
}

/// #5600: an unquoted object key, a destructuring key and a closure parameter read `a::b` as
/// one name in jq mode (the `::` takes no whitespace and needs a name after it).
#[test]
fn a_qualified_name_is_an_object_key_and_a_parameter_in_jq_mode_5600() {
    for program in [
        "{a::b: 1}",
        "{a::b}",
        "{a::b::c: 1}",
        ". as {a::b: $x} | $x",
        "def f(a::b): a::b; f(1)",
        "def f($a::b): $a::b; f(1)",
        "label $a::b | break $a::b",
    ] {
        assert!(parse_program(program).is_ok(), "{program}");
    }
    for program in [
        "{a::: 1}",
        "{a::1: 1}",
        "{a ::b: 1}",
        "def f(a:: b): 1; f(1)",
    ] {
        assert!(parse_program(program).is_err(), "{program}");
    }
    match parse_program("{a::b: 1}").map(|p| p.expr) {
        Ok(Expr::Object(entries)) => {
            assert!(matches!(&entries[..], [e] if e.key == ObjectKey::Literal("a::b".into())));
        }
        other => panic!("parsed to {other:?}"),
    }
}

/// #5590: a surrogate pair is one character, a lone low surrogate is U+FFFD and a high
/// surrogate with no low half is an error, whichever of the two literal paths reads it.
#[test]
fn a_surrogate_pair_escape_in_a_literal_is_one_character_5590() {
    let lit = |escapes: &str| {
        let program = format!("\"{escapes}\"");
        match parse_program(&program).map(|p| p.expr) {
            Ok(Expr::Literal(Literal::String(s))) => Some(s.into_string()),
            other => panic!("`{program}` parsed to {other:?}"),
        }
    };
    assert_eq!(lit("\\ud83d\\ude00").as_deref(), Some("😀"));
    assert_eq!(lit("a\\ude00b").as_deref(), Some("a\u{fffd}b"));
    for bad in [
        "\\ud83d",
        "\\ud83dx",
        "\\ud83d\\u0041",
        "\\ud83d\\ud83d\\ude00",
    ] {
        assert!(parse_program(&format!("\"{bad}\"")).is_err(), "{bad}");
    }
}

/// #5590: a keyword right after the dot is a field name; after a gap the dot is the identity.
#[test]
fn a_keyword_after_the_dot_is_a_field_in_jq_mode_5590() {
    for kw in ["then", "elif", "else", "end", "as", "catch", "and", "or"] {
        assert_eq!(
            parse_program(&format!(".{kw}")).map(|p| p.expr).unwrap(),
            Expr::Field(kw.into()),
            ".{kw}"
        );
    }
    assert!(parse_program("if . then 1 end").is_ok());
    assert!(parse_program(". and true").is_ok());
}
/// The patterns of the `reduce` an `ireduce` filter parses to, in yq mode.
fn ireduce_patterns(filter: &str) -> Vec<Pattern> {
    match parse_with_mode_and_extensions(filter, ParserMode::Yq, true).unwrap() {
        Expr::Reduce { patterns, .. } => patterns,
        other => panic!("{filter:?} parsed to {other:?}"),
    }
}

/// #6088: an `ireduce` whose update reads the loop variable's node binds the element and one
/// variable per distinct read, and declines wherever it could not tell which `$i` a read means.
#[test]
fn ireduce_node_reads_bind_a_variable_per_distinct_read_6088() {
    // One read, read twice: one variable beside the element.
    let Pattern::Array(vars) =
        &ireduce_patterns(".[] as $i ireduce([]; . + [($i|path), ($i|path)])")[0]
    else {
        panic!("the reads were not bound");
    };
    assert_eq!(vars.len(), 2);
    // Two reads, two variables.
    let Pattern::Array(vars) =
        &ireduce_patterns(".[] as $i ireduce([]; . + [($i|path), ($i|key)])")[0]
    else {
        panic!("the reads were not bound");
    };
    assert_eq!(vars.len(), 3);
}

/// #9483: chained reads off the loop variable (`$i | parent | key`, `($i | parent) | key`,
/// `$i | .y | parent | key`, `$i | parent(2) | key`) bind the whole read chain up through its
/// last hoistable node read, deduplicating identical chains and stopping before a stage that
/// mentions `$i` or a variable bound inside UPDATE.
#[test]
fn ireduce_chained_node_reads_bind_whole_chain_9483() {
    for (filter, expected_vars) in [
        (".[] as $i ireduce(0; $i | parent | key)", 2),
        (".[] as $i ireduce(0; ($i | parent) | key)", 2),
        (".[] as $i ireduce(0; $i | .y | parent | key)", 2),
        (".[] as $i ireduce(0; $i | parent(2) | key)", 2),
        (
            ".[] as $i ireduce([]; . + [($i | parent | key), (($i | parent) | key)])",
            2,
        ),
        (".[] as $i ireduce(0; ($i | parent) | ($i | key))", 3),
        (
            ".[] as $i ireduce(0; . as $k | $i | parent | select(. == $k))",
            2,
        ),
    ] {
        let Pattern::Array(vars) = &ireduce_patterns(filter)[0] else {
            panic!("the chained read was not bound: {filter}");
        };
        assert_eq!(vars.len(), expected_vars, "{filter}");
    }
    // Outer `ireduce` leaves an inner `ireduce`'s rewritten read tuple untouched and does not
    // hoist reads out of a dead `; V` block.
    for filter in [
        ".[] as $a ireduce(0; $a[] as $b ireduce(0; $b | key))",
        ".[] as $z ireduce(0; ($z | parent | .a = 9 | key); 1)",
    ] {
        let expected = vec![Pattern::Var(
            if filter.contains("$a") { "a" } else { "z" }.into(),
        )];
        assert_eq!(ireduce_patterns(filter), expected, "{filter}");
    }
}

/// #10076: an encoder right after `$i` is one read, the slot of `"\($i)"` included; one after another
/// stage of the chain, or in a fold that may answer a node of the document, is left to the value.
#[test]
fn ireduce_binds_the_text_of_the_loop_variables_node_10076() {
    for (filter, expected_vars) in [
        (".[] as $i ireduce(0; $i | to_yaml)", 2),
        (".[] as $i ireduce(0; $i | @yaml)", 2),
        (
            r#".[] as $i ireduce(0; ($i | tostring) + "\($i)" + "<\($i)>")"#,
            2,
        ),
        (
            ".[] as $i ireduce(0; ($i | to_yaml) + ($i | to_yaml(4)))",
            3,
        ),
        (".[] as $i ireduce(0; ($i | to_yaml) + ($i | key))", 3),
        (".[] as $i ireduce((\"\", []); . + [$i | to_yaml])", 2),
        (".[] as $i ireduce({}; . + {(\"\\($i)\"): 1})", 2),
        // A path under `$i`, where the update is `. + ...` and evaluates all of it.
        (".[] as $i ireduce(0; . + ($i.a | to_yaml))", 2),
        (
            ".[] as $i ireduce(0; . + ($i | .a | to_yaml) + \"\\($i[0])\")",
            3,
        ),
        (".[] as $i ireduce([]; . + [$i[] | to_yaml | length])", 2),
        (
            ".[] as $i ireduce({}; . + {(\"\\($i.a)\"): ($i.a.b | @yaml)})",
            3,
        ),
    ] {
        let Pattern::Array(vars) = &ireduce_patterns(filter)[0] else {
            panic!("the text was not bound: {filter}");
        };
        assert_eq!(vars.len(), expected_vars, "{filter}");
    }
    for filter in [
        ".[] as $i ireduce(0; $i | .a | to_yaml)",
        ".[] as $i ireduce(0; . | to_yaml)",
        ".[] as $i ireduce(0; $i | to_json)",
        // The step may skip the path, whose error the fold would then raise, or run it over nothing.
        ".[] as $i ireduce(0; . + (select(. > 1) | $i.a | to_yaml))",
        ".[] as $i ireduce(0; . + (.a | [$i.a | to_yaml]))",
        ".[] as $i ireduce(0; ($i.a | to_yaml) + .)",
        ".[] as $i ireduce(0; . * ($i.a | to_yaml))",
        ".[] as $i ireduce(0; . + ($i.a | to_yaml) + $i.b)",
        // The result may be a node of the document, or keep one's presentation.
        ".[] as $i ireduce(.; . + ($i | tostring))",
        ".[] as $i ireduce({}; .[$i | tostring] = 1)",
        ".[] as $i ireduce(0; select(($i | tostring) == \"1\"))",
        ".[] as $i ireduce([]; . + [$i, ($i | tostring)])",
    ] {
        assert_eq!(
            ireduce_patterns(filter),
            vec![Pattern::Var("i".into())],
            "{filter}"
        );
    }
}

/// #8444: in yq mode a literal string bound yq's `parseInt` reads folds into the static slice
/// its integer would, so `.a["1":]` and `.a[1:]` are one program; a refused one, and every
/// string in jq mode, stays a runtime bound.
#[test]
fn a_numeric_string_slice_bound_folds_in_yq_mode_8444() {
    let yq = |src: &str| parse_with_mode(src, ParserMode::Yq).expect(src);
    for (string, number) in [
        (".a[\"1\":]", ".a[1:]"),
        (".a[(\"1\"):]", ".a[1:]"),
        (".a[:\"2\"]", ".a[:2]"),
        (".a[\"0\":\"2\"]", ".a[0:2]"),
        (".a[\"-1\":]", ".a[-1:]"),
        (".a[\"0x1\":]", ".a[1:]"),
        (".[\"1\":]", ".[1:]"),
    ] {
        assert_eq!(yq(string), yq(number), "{string}");
    }
    let static_slice = |e: &Expr| {
        let mut found = false;
        super::super::walk::any_subexpr(e, &mut |x| {
            found |= matches!(x, Expr::Slice { .. });
            false
        });
        found
    };
    for src in [".a[\"x\":]", ".a[\"1.5\":]", ".a[\"\":]"] {
        assert!(!static_slice(&yq(src)), "{src}");
    }
    assert!(!static_slice(&parse(".a[\"1\":]").unwrap()));
}

#[test]
fn ireduce_leaves_a_fold_it_cannot_read_as_written_6088() {
    let single = vec![Pattern::Var("i".into())];
    for filter in [
        // No node read.
        ".[] as $i ireduce([]; . + [$i])",
        // A `$i` the update binds again, by every binder there is.
        ".[] as $i ireduce([]; . + [($i|path)] | . as $i | .)",
        ".[] as $i ireduce([]; . + [($i|path)] | . as [$i] | .)",
        ".[] as $i ireduce([]; . + [($i|path)] | (.[] as $i ireduce(0; .)))",
        ".[] as $i ireduce([]; . + [($i|path)] | [foreach .[] as $i (0; .)])",
        ".[] as $i ireduce([]; . + [($i|path)] | def f($i): .; f(1))",
    ] {
        assert_eq!(ireduce_patterns(filter), single, "{filter}");
    }
    // A pattern that is not a single `$i`.
    let patterns = ireduce_patterns(".[] as [$a, $b] ireduce([]; . + [($a|path)])");
    assert_eq!(patterns.len(), 1);
    assert!(matches!(&patterns[0], Pattern::Array(vars) if vars.len() == 2));
}

/// #7739: an operator jq compiles into a call is a shadow candidate only in
/// a jq-mode program that may `def` that call, and never over two constants.
#[test]
fn operators_are_shadow_candidates_only_where_a_def_may_reach_them_7739() {
    use super::super::walk::any_subexpr;
    // Every candidate, the ones nested in another's fallback included.
    fn collect(e: &Expr, names: &mut Vec<String>) {
        any_subexpr(e, &mut |x| {
            if let Expr::FuncCall {
                name,
                builtin_fallback: Some(fallback),
                ..
            } = x
            {
                names.push(name.clone());
                collect(fallback, names);
            }
            false
        });
    }
    let candidates = |e: &Expr| {
        let mut names = Vec::new();
        collect(e, &mut names);
        names
    };
    // No such `def`: the tree is the one it always was.
    for src in [
        ". + 1",
        "-1",
        "-.",
        "..",
        "@csv",
        "\"a\\(1)\"",
        ".a |= 1",
        ".a += 1",
        ".a = 1",
    ] {
        assert_eq!(
            candidates(&parse(src).unwrap()),
            Vec::<String>::new(),
            "{src}"
        );
    }
    assert!(matches!(parse("-1").unwrap(), Expr::Literal(_)));
    for (src, want) in [
        ("def _plus(a;b): 1; . + 1", &["_plus"][..]),
        ("def _plus(a;b): 1; 1 + 2", &[]),
        ("def _plus(a;b): 1; [1] + {\"a\":[2]}", &[]),
        ("def _plus(a;b): 1; -1 + 2", &["_plus"]),
        ("def _negate: 1; -1", &["_negate"]),
        ("def _equal(a;b): 1; 1 == .", &["_equal"]),
        ("def recurse: 1; ..", &["recurse"]),
        ("def f(recurse): ..; f(1)", &["recurse"]),
        ("def format(f): f; @csv", &["format"]),
        ("def format(f): f; \"a\\(1)b\"", &["format"]),
        ("def _plus(a;b): 1; \"a\\(1)b\"", &["_plus", "_plus"]),
        ("def _modify(p;f): 1; .a |= 1", &["_modify"]),
        ("def _modify(p;f): 1; .a += 1", &["_modify"]),
        ("def _plus(a;b): 1; .a += 1", &["_plus"]),
        ("def _assign(p;v): 1; .a = 1", &["_assign"]),
    ] {
        let mut got = candidates(&parse(src).unwrap());
        got.sort();
        assert_eq!(got, want, "{src}");
    }
    // yq has no such calls.
    let yq = parse_with_mode_and_extensions("def _plus(a;b): 1; . + 1", ParserMode::Yq, true)
        .expect("parses");
    assert_eq!(candidates(&yq), Vec::<String>::new());
}

/// #8003: in yq mode, `=`, `|=`, `+=`, `-=`, comparisons and metadata assignments share
/// precedence 40 with `as` and fold right, while `*=` sits at precedence 42 alongside
/// `+ - * / % //`.
#[test]
fn yq_forty_group_and_mul_assign_precedence_8003() {
    let yq = |src: &str| parse_with_mode(src, ParserMode::Yq).unwrap();
    let yq_ext = |src: &str| parse_with_mode_and_extensions(src, ParserMode::Yq, true).unwrap();

    // `*=` sits at precedence 42, tighter than `=` and `==`, and folds right with `+`.
    assert!(matches!(
        yq(".[0] *= .[1] == 2"),
        Expr::Compare {
            op: CompareOp::Eq,
            left,
            ..
        } if matches!(*left, Expr::CompoundAssign { op: AssignOp::Mul(_), .. })
    ));
    assert!(matches!(
        yq(".[0] *= .[1] = 5"),
        Expr::Assign { path, .. }
            if matches!(*path, Expr::CompoundAssign { op: AssignOp::Mul(_), .. })
    ));
    assert!(matches!(
        yq(".[0] *= .[1] + 5"),
        Expr::CompoundAssign {
            op: AssignOp::Mul(_),
            value,
            ..
        } if matches!(*value, Expr::Arithmetic { op: ArithOp::Add, .. })
    ));
    // `*=` binds tighter than `as`, so `.[0] *= .[] as $x ireduce (0; .)` is a fold.
    assert!(matches!(
        yq(".[0] *= .[] as $x ireduce (0; .)"),
        Expr::Reduce { input, .. }
            if matches!(*input, Expr::CompoundAssign { op: AssignOp::Mul(_), .. })
    ));
    // Precedence-40 operators before `as $x ireduce (...)` lower to yq's runtime error naming
    // the outermost operator.
    for (src, op) in [
        (".[0] = .[] as $x ireduce (0; .)", "ASSIGN"),
        (".[0] |= .[] as $x ireduce (0; .)", "ASSIGN"),
        (".[0] += .[] as $x ireduce (0; .)", "ADD_ASSIGN"),
        (".[0] -= .[] as $x ireduce (0; .)", "SUBTRACT_ASSIGN"),
        (".[0] == .[] as $x ireduce (0; .)", "EQUALS"),
        (".[0] != .[] as $x ireduce (0; .)", "NOT_EQUALS"),
        (".[0] < .[] as $x ireduce (0; .)", "COMPARE"),
        (".[0] tag = .[] as $x ireduce (0; .)", "ASSIGN_TAG"),
        (".[0] *= .[1] = .[] as $x ireduce (0; .)", "ASSIGN"),
        (".[0] += .[1] = .[] as $x ireduce (0; .)", "ADD_ASSIGN"),
    ] {
        let expected = format!("reduce must be given a variables assignment, got {op} instead");
        assert!(
            matches!(
                yq(src),
                Expr::Error(Some(msg))
                    if matches!(
                        *msg,
                        Expr::Alternative(ref lit, _)
                            if matches!(**lit, Expr::Literal(Literal::String(ref s)) if s.as_str() == expected)
                    )
            ),
            "{src}"
        );
    }
    // jq-only `//=`, `/=`, `%=` under `--jq-extensions` keep working without a yq op name.
    for op in ["//=", "/=", "%="] {
        let src = format!(".[0] {op} .[] as $x ireduce (0; .)");
        assert!(matches!(yq_ext(&src), Expr::Reduce { .. }), "{src}");
    }
    // jq mode is untouched: `.[0] = .[1] as $x | $x` still binds `$x` on the right of `=`.
    assert!(matches!(
        parse(".[0] = .[1] as $x | $x").unwrap(),
        Expr::Assign { value, .. } if matches!(*value, Expr::As { .. })
    ));
}
