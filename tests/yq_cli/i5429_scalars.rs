//! #5429, ADR-0030 P2 (scalars, decisions 5, 7 and 10): an arithmetic result is a copy of its left
//! operand's node in yq, so it prints with that node's comment, anchor, tag and quoting. A bound
//! scalar (`.n as $v | [$v + 0]`) lost all of it, and a result read straight from two nodes
//! (`[.n + .f]`) took the *right* operand's instead. Every output is captured from yq v4.53.3, and
//! every YAML output is read back.

use anyhow::Result;

use crate::run_yq_stdin;

/// Run every `(filter, want)` row over `input`, and read each YAML output back.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
        let (_, code) = run_yq_stdin(".", &stdout, &["-o", "json"])?;
        assert_eq!(code, 0, "`{filter}`'s output reads back");
    }
    Ok(())
}

const DOC: &str = "n: 5 # n\na: &x !!str hi # c\ns: 'q' # s\nt: \"dq\"\nf: 1.5 # f\n";

#[test]
fn test_arithmetic_on_a_bound_scalar_keeps_its_node_5429() -> Result<()> {
    check(
        DOC,
        &[
            // ADR-0030 P2 point 7's capture table, through a binding.
            (".n as $v | [$v + 0]", "- 5 # n\n"),
            (".n as $v | [$v * 1]", "- 5 # n\n"),
            (".n as $v | [$v - 0]", "- 5 # n\n"),
            (".a as $v | [$v + \"\"]", "- &x !!str hi # c\n"),
            (".s as $v | [$v + \"\"]", "- 'q' # s\n"),
            (".n as $v | [($v + 0) | .]", "- 5 # n\n"),
            (".n as $v | [$v + 0, $v]", "- 5 # n\n- 5 # n\n"),
            // A mapping entry built from the result keeps it too (#9003's entry stamps).
            (".n as $v | {\"k\": ($v + 0)}", "k: 5 # n\n"),
            (".a as $v | {\"k\": ($v + \"\")}", "k: &x !!str hi # c\n"),
            (".n as $v | [$v, $v + 0]", "- 5 # n\n- 5 # n\n"),
            (".n as $v | [$v + (0, 0)]", "- 5 # n\n- 5 # n\n"),
            (".n as $v | [[$v + 0]]", "- - 5 # n\n"),
            (".n as $v | [$v + 0] + [1]", "- 5 # n\n- 1\n"),
            (".n as $v | [$v + 0 | select(true)]", "- 5 # n\n"),
            (".n as $v | [($v + 0) as $w | $w]", "- 5 # n\n"),
            // An absent right operand leaves the left one as it is.
            (".n as $v | [$v + .zz]", "- 5 # n\n"),
            // A stage that reads the result's node still answers for the left operand.
            (".n as $v | [$v + 0 | key]", "- n\n"),
            // Not printed as a sequence: no presentation either way.
            (".n as $v | $v + 0", "5\n"),
        ],
    )
}

#[test]
fn test_arithmetic_on_a_bound_spelled_scalar_keeps_its_spelling_5429() -> Result<()> {
    check(
        "q: 'x'\nh: 0x1F\ne: 1e3\no: 0o17\nz: ~\n",
        &[
            (".q as $v | [$v + \"\"]", "- 'x'\n"),
            (".h as $v | [$v + 0]", "- 0x1F\n"),
            (".o as $v | [$v + 0]", "- 0o17\n"),
            (".e as $v | [$v + 0]", "- !!float 1000\n"),
            (".z as $v | [$v + 0]", "- 0\n"),
        ],
    )?;
    // A node spelled otherwise than its value prints keeps its spelling (`0x1F`, `!!float 3`).
    // `~ + null` is a plain `null`: yq's `null + x` is a copy of `x`, here a literal.
    check(
        "z: ~ # z\nm: Null\nh: 0x1F # h\nb: !!float 3 # b\n",
        &[
            (".z as $v | [$v + null]", "- null\n"),
            (".m as $v | [$v + null]", "- null\n"),
            (".h as $v | [$v + 0]", "- 0x1F # h\n"),
            (".b as $v | [$v + 0]", "- !!float 3 # b\n"),
        ],
    )
}

#[test]
fn test_two_node_arithmetic_keeps_the_left_operands_presentation_5429() -> Result<()> {
    // Before: the right operand's comment and quoting, or both operands' marks mixed
    // (`[.a + .s]` printed `&x !!str 'hiq' # s`).
    check(
        DOC,
        &[
            ("[.n + .f]", "- 6.5 # n\n"),
            ("[.f + .n]", "- 6.5 # f\n"),
            ("[.n * .f]", "- 7.5 # n\n"),
            ("[0 + .n]", "- 5\n"),
            ("[1 * .n]", "- 5\n"),
            ("[.s + .a]", "- 'qhi' # s\n"),
            ("[.a + .s]", "- &x !!str hiq # c\n"),
            ("[.t + .s]", "- \"dqq\"\n"),
            ("[\"\" + .s]", "- q\n"),
            ("{\"k\": .n + .f}", "k: 6.5 # n\n"),
            ("{\"k\": 0 + .n}", "k: 5\n"),
            // Unchanged rows: `null + x` is `x`, and a single node operand keeps its own.
            ("[null + .n]", "- 5 # n\n"),
            ("[.n + 1]", "- 6 # n\n"),
            ("[.a + \"!\"]", "- &x !!str hi! # c\n"),
        ],
    )?;
    check(
        "n: 5 # n\nf: 1.5 # f\ng: 2\n",
        &[
            // The merge flags change nothing for two scalars.
            ("[.n *n .f]", "- 7.5 # n\n"),
            ("[.n *? .f]", "- 7.5 # n\n"),
            ("[.n *+ .f]", "- 7.5 # n\n"),
            ("[.n *d .f]", "- 7.5 # n\n"),
            ("[.n + .g + .f]", "- 8.5 # n\n"),
            ("[.g + .n + .f]", "- 8.5\n"),
            ("[.g + .f]", "- 3.5\n"),
        ],
    )
}

#[test]
fn test_arithmetic_keeps_an_anchor_once_per_result_5429() -> Result<()> {
    // yq prints a duplicate `&x` and reads it back (ADR-0030 P2 point 8); an alias whose anchor
    // is not printed before it is printed as its value (the anchor soundness rule, as `[.b]`).
    check(
        "a: &x 5 # c\nb: *x\ns: &q 'hi' # sq\n",
        &[
            (".a as $v | [$v + 0, $v + 0]", "- &x 5 # c\n- &x 5 # c\n"),
            (
                ".s as $v | [$v + \"\", $v]",
                "- &q 'hi' # sq\n- &q 'hi' # sq\n",
            ),
            ("[.a + 0, .b + 0]", "- &x 5 # c\n- *x\n"),
            (".b as $v | [$v + 0]", "- 5\n"),
        ],
    )
}

#[test]
fn test_value_changing_arithmetic_on_a_bound_scalar_stays_plain_5429() -> Result<()> {
    // ADR-0030 P2 point 10, recorded in the limitations page: yq keeps the left node's
    // presentation on a changed value too (`- 6 # n`, `- 1.5 # f` for a float literal it
    // respells); a bound operand's result keeps none.
    check(
        "n: 5 # n\nf: 1.50 # f\n",
        &[
            (".n as $v | [$v + 1]", "- 6\n"),
            (".f as $v | [$v + 0]", "- 1.5\n"),
        ],
    )?;
    // The same for a value whose node spells it another way (yq: `- !!int 0 # k`, `- 5 # p`).
    check(
        "k: !!int -0 # k\np: +5 # p\n",
        &[
            (".k as $v | [$v - 0]", "- 0\n"),
            (".p as $v | [$v + 0]", "- 5\n"),
        ],
    )?;
    // A collection carries its own handle, which arithmetic does not hand on (yq: `- {a: 1} # m`).
    check("m: {a: 1} # m\n", &[(".m as $v | [$v + {}]", "- a: 1\n")])
}

#[test]
fn test_arithmetic_json_output_is_unchanged_5429() -> Result<()> {
    for (filter, want) in [
        (".n as $v | [$v + 0]", "[5]\n"),
        (".a as $v | [$v + \"\"]", "[\"hi\"]\n"),
        ("[.n + .f]", "[6.5]\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o", "json", "-I0"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{filter}`");
    }
    Ok(())
}

#[test]
fn test_json_input_keeps_no_presentation_through_arithmetic_5429() -> Result<()> {
    // yq's JSON decoder gives its nodes no style, so a JSON-sourced node is never handed on.
    let json = "{\"m\": {\"x\": \"s\", \"y\": 2.50, \"n\": 5}}";
    for (filter, want) in [
        (".m.y as $v | [$v + 0]", "- 2.5\n"),
        (".m.n as $v | [$v + 0]", "- 5\n"),
        (".m.x as $v | [$v + \"\"]", "- s\n"),
        ("[.m.x + \"\"]", "- s\n"),
        (".m as $x | [$x]", "- x: s\n  y: 2.5\n  n: 5\n"),
    ] {
        let (stdout, code) = run_yq_stdin(filter, json, &["-p", "json", "-o", "yaml"])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{filter}`");
    }
    Ok(())
}

#[test]
fn test_a_null_left_operand_follows_yqs_operator_5429() -> Result<()> {
    // yq's `null * x` and a `null` with an empty right operand are a copy of the left node; its
    // `null + x` and `null - x` are a copy of the right one, at the left operand's position
    // (v4.53.3). The traced route prints that copy; a bound operand keeps the position.
    check(
        "z: &a null # z\nw: null # w\nn: 5 # n\ns: hi # s\nk: ~ # k\n",
        &[
            (".z as $v | [$v + null]", "- null\n"),
            (".z as $v | [$v - null]", "- null\n"),
            (".z as $v | [$v + {}]", "- {}\n"),
            (".w as $v | [$v + null]", "- null\n"),
            (".z as $v | [$v + .zz]", "- &a null # z\n"),
            (".z as $v | [$v * null]", "- &a null # z\n"),
            (".z as $v | [$v * .w]", "- &a null # z\n"),
            (".z as $v | [$v *+ null]", "- &a null # z\n"),
            (".k as $v | [$v * null]", "- ~ # k\n"),
            (".k as $v | [$v + .zz]", "- ~ # k\n"),
            (".z as $v | [$v + .n | key]", "- z\n"),
            (".z as $v | [$v + .n | path]", "- - z\n"),
            (".z as $v | [$v - .n | key]", "- z\n"),
            (".z as $v | [$v * .w | key]", "- z\n"),
            ("[.z + .n]", "- 5 # n\n"),
            ("[.z - .n]", "- 5 # n\n"),
            ("[.z * .w]", "- &a null # z\n"),
        ],
    )?;
    // A `~` left operand is a null too.
    check(
        "z: ~ # z\nn: 5 # n\nk: ~ # k\nw: null # w\n",
        &[
            (".z as $v | [$v * .w]", "- ~ # z\n"),
            (".z as $v | [$v + null]", "- null\n"),
            (".z as $v | [$v + .n | key]", "- z\n"),
        ],
    )
}

const TAGGED: &str = "i: !!int 5 # i\nf: !!float 1.5 # f\ns: !!str hi # s\nn: !!null null # n\n\
c: !custom 7 # c\nfi: !!float 5 # fi\nbn: !!binary aGk= # bn\nm: !!merge x # m\nk: 5 # k\nq: \"q\" # q\n";

/// A node keeps its explicit tag through arithmetic where yq's copy does: a custom tag, and a
/// core tag the result's own type keeps (`!!float 5 + 0` is still `!!float`). Read straight from
/// the document, `!!binary` and `!!merge` strings take yq's `!!str`.
#[test]
fn test_a_tag_the_result_keeps_stays_on_the_node_5429() -> Result<()> {
    check(
        TAGGED,
        &[
            (".i as $v | [$v + 0]", "- !!int 5 # i\n"),
            (".f as $v | [$v * 1]", "- !!float 1.5 # f\n"),
            (".s as $v | [$v + \"\"]", "- !!str hi # s\n"),
            (".n as $v | [$v * null]", "- !!null null # n\n"),
            (".c as $v | [$v + 0]", "- !custom 7 # c\n"),
            (".fi as $v | [$v + 0]", "- !!float 5 # fi\n"),
            ("[.bn + \"\"]", "- !!str aGk= # bn\n"),
            ("[.m + \"\"]", "- !!str x # m\n"),
            (".bn as $v | [$v + \"\" | tag]", "- '!!str'\n"),
        ],
    )?;
    // yq refuses arithmetic on a boolean, but an empty right operand hands the left one on.
    check(
        "b: !!bool true # b\n",
        &[(".b as $v | [$v + .zz]", "- !!bool true # b\n")],
    )
}

/// `line` and `style` of a result that is its left operand's node answer that node's, as yq's
/// copy does, under `-o=json` too and over a file whose lines hold no presentation.
#[test]
fn test_line_and_style_of_a_kept_node_are_its_own_5429() -> Result<()> {
    for (filter, input, args, want) in [
        (".k as $v | [$v + 0 | line]", TAGGED, &[][..], "- 9\n"),
        (
            ".k as $v | [$v + 0 | line]",
            TAGGED,
            &["-o", "json", "-I0"][..],
            "[9]\n",
        ),
        (".k as $v | [$v + 0 | style]", TAGGED, &[][..], "- \"\"\n"),
        (
            ".q as $v | [$v + \"\" | style]",
            TAGGED,
            &[][..],
            "- double\n",
        ),
        (
            ".q as $v | [$v + \"\" | style]",
            TAGGED,
            &["-o", "json", "-I0"][..],
            "[\"double\"]\n",
        ),
        (
            ".k as $v | [$v + 0 | line]",
            "k: 5\nq: \"q\"\n",
            &[][..],
            "- 1\n",
        ),
        (
            ".q as $v | [$v + \"\" | style]",
            "k: 5\nq: \"q\"\n",
            &[][..],
            "- double\n",
        ),
        (
            ".q as $v | [$v + \"\" | line]",
            "k: 5\nq: \"q\"\n",
            &[][..],
            "- 2\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "`{filter}` {args:?}");
    }
    Ok(())
}

/// Rows a bound operand leaves plain, recorded in `docs/compliance/yq/limitations.md`. yq's
/// `null + x` and `null - x` copy the right node's presentation to the left operand's position,
/// which no one cursor holds (yq: `- 5 # n`, `- null # w`, `- hi # s`, `- ~ # k`, whose `~` is the
/// value's own since #9106); and a `!!binary`
/// or `!!merge` string through `+ ""` is retagged `!!str` with its comment kept (yq:
/// `- !!str aGk= # b`).
#[test]
fn test_rows_the_scalars_slice_leaves_plain_5429() -> Result<()> {
    check(
        "z: &a null # z\nw: null # w\nn: 5 # n\ns: hi # s\nk: ~ # k\n",
        &[
            (".z as $v | .w as $u | [$v + $u]", "- null\n"),
            (".z as $v | [$v - .w]", "- null\n"),
            (".z as $v | [$v + .n]", "- 5\n"),
            (".z as $v | [$v - .n]", "- 5\n"),
            (".z as $v | [$v + .s]", "- hi\n"),
            (".z as $v | [$v + (.n, .s)]", "- 5\n- hi\n"),
            (".z as $v | [$v + .k]", "- ~\n"),
            (".n as $u | [null + $u]", "- 5\n"),
        ],
    )?;
    check(
        "z: ~ # z\nn: 5 # n\n",
        &[
            (".z as $v | [$v + .n]", "- 5\n"),
            (".z as $v | [$v - .n]", "- 5\n"),
        ],
    )?;
    check(
        "b: !!binary aGk= # b\nm: !!merge x # m\n",
        &[
            (".b as $v | [$v + \"\"]", "- aGk=\n"),
            (".m as $v | [$v + \"\"]", "- x\n"),
        ],
    )
}

#[test]
fn test_a_float_spelled_as_yq_prints_it_keeps_its_node_5429() -> Result<()> {
    // A document float is a literal and arithmetic hands back a plain float: one spelling when
    // the literal is how yq prints the float (`1.5`). A respelled one (`1.50`, `+1.5`, `1e3`,
    // `2.0`) is yq's value-changing case, recorded in limitations.md: yq prints `- 1.5 # g`.
    check(
        "f: 1.5 # f\ng: 1.50 # g\nh: +1.5 # h\nx: 2.0 # x\n",
        &[
            (".f as $v | [$v + 0]", "- 1.5 # f\n"),
            (".f as $v | [$v + 0.0]", "- 1.5 # f\n"),
            (".f as $v | [$v * 1]", "- 1.5 # f\n"),
            (".f as $v | [$v - 0]", "- 1.5 # f\n"),
            (".g as $v | [$v + 0]", "- 1.5\n"),
            (".h as $v | [$v + 0]", "- 1.5\n"),
            (".x as $v | [$v + 0]", "- !!float 2\n"),
            (".f as $v | [$v + 1]", "- 2.5\n"),
        ],
    )
}

/// #8992: scalar arithmetic past the 64-check plain-document gate keeps exact yq v4.53.3 output
/// across plain docs, annotated arrays/objects, repeated cursors, multi-doc streams, and `--eval-all`.
#[test]
fn test_scalar_gate_and_stamped_scalars_past_64_8992() -> Result<()> {
    let plain_64: String = (1..=64).map(|i| format!("- {i}\n")).collect();
    let plain_65: String = (1..=65).map(|i| format!("- {i}\n")).collect();
    let plain_70: String = (1..=70).map(|i| format!("- {i}\n")).collect();
    for (doc, want_len) in [
        (&plain_64, "64\n"),
        (&plain_65, "65\n"),
        (&plain_70, "70\n"),
    ] {
        let (out, code) = run_yq_stdin("[.[] | . + 0] | length", doc, &[])?;
        assert_eq!((out.as_str(), code), (want_len, 0));
    }
    check(
        &plain_70,
        &[("[.[] | . + 0] | .[63:66]", "- 64\n- 65\n- 66\n")],
    )?;

    let mut annot: String = (1..=65).map(|i| format!("- {i} # c{i}\n")).collect();
    annot.push_str("- 0x1F # hx\n- &a 9 # an\n- *a\n");
    check(
        &annot,
        &[
            (
                "[.[] | . as $v | $v + 0] | .[64:]",
                "- 65 # c65\n- 0x1F # hx\n- &a 9 # an\n- *a\n",
            ),
            (
                "[.[] | .] | .[64:]",
                "- 65 # c65\n- 0x1F # hx\n- &a 9 # an\n- *a\n",
            ),
        ],
    )?;
    check(
        "x: 5 # x\ns: 'q' # s\nh: 0x1F # h\nt: !!str hi # t\n",
        &[(
            ".x as $x | .s as $s | .h as $h | .t as $t | \
             {\"a\": ($x + 0), \"b\": ($s + \"\"), \"c\": ($h + 0), \"d\": ($t + \"\")}",
            "a: 5 # x\nb: 'q' # s\nc: 0x1F # h\nd: !!str hi # t\n",
        )],
    )?;
    // Mixed cursor + computed scalar + repeated elements keep cursor presentation.
    check(
        "a: 5 # a\nb: 6 # b\n",
        &[(
            "[(.a + 0), .a, (.b + 0), .b]",
            "- 5 # a\n- 5 # a\n- 6 # b\n- 6 # b\n",
        )],
    )?;
    // `--eval-all`: plain >64-node first doc must not poison annotated second doc.
    let plain_70_str: String = (1..=70).map(|i| format!("- a{i}\n")).collect();
    let multi_str = format!("{plain_70_str}---\n- x # keep\n- y # two\n");
    let (ea_str_out, code) = run_yq_stdin("[.[] | . + \"\"]", &multi_str, &["ea"])?;
    assert_eq!(
        (ea_str_out.as_str(), code),
        (format!("{plain_70_str}- x # keep\n- y # two\n").as_str(), 0)
    );
    let multi_input = format!("{plain_70}---\n- 1 # keep\n- 2 # two\n");
    let (ea_out, code) = run_yq_stdin("[.[] | .]", &multi_input, &["ea"])?;
    assert_eq!(
        (ea_out.as_str(), code),
        (format!("{plain_70}- 1 # keep\n- 2 # two\n").as_str(), 0)
    );
    // Multi-doc stream: doc 1 caches plain_document = 1; doc 2's fresh gate keeps its comments.
    let (stream_out, code) = run_yq_stdin("{\"k\": [.[] | . + 0]}", &multi_input, &[])?;
    assert_eq!(code, 0);
    assert!(
        stream_out.ends_with("---\nk:\n  - 1 # keep\n  - 2 # two\n"),
        "unexpected multi-doc tail: {stream_out:?}"
    );
    // `load(...)`: >64 scalar checks on plain main doc must not poison loaded annotated file.
    let mut tmp = tempfile::NamedTempFile::new()?;
    std::io::Write::write_all(&mut tmp, annot.as_bytes())?;
    let load_path = tmp.path().display().to_string().replace('\\', "/");
    for (expr, expected) in [
        (".[65] + 0", "0x1F\n"),
        (".[65] + 0 | line_comment", "hx\n"),
        (".[0] + 0 | line_comment", "c1\n"),
    ] {
        let load_filter =
            format!("([.[] | . + 0] | length) as $_ | load(\"{load_path}\") | {expr}");
        let (load_out, code) = run_yq_stdin(&load_filter, &plain_70, &[])?;
        assert_eq!((load_out.as_str(), code), (expected, 0), "{expr}");
    }
    // `|=` bridge active alongside scalar arithmetic, plus indexing a `StampedScalars` sequence.
    check(
        "x: 5 # x\ny: 2 # y\n",
        &[
            ("(.x |= . + 0) | .x as $v | [$v + 0]", "- 5 # x\n"),
            (". |= (.x as $v | {\"k\": ($v + 0)})", "k: 5 # x\n"),
        ],
    )?;
    check(
        "- 1 # c1\n- 2 # c2\n",
        &[
            ("[.[] | . + 0] | .[1] | line_comment", "c2\n"),
            ("([.[] | . + 0])[1] | line_comment", "c2\n"),
        ],
    )
}
