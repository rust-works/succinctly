//! #8266: yq's `omit` on a sequence keeps item `i` unless a listed node equals the `!!int` node
//! spelled `i` (`recursiveNodeEqual`), so an alias in the list matches nothing, and it leaves an
//! alias node alone, so `omit` on a sequence reached through an alias keeps every item.
//! Every row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I0"];
const EA_JSON: &[&str] = &["--eval-all", "-o=json", "-I0"];

const DOC: &str = "s: [a, b, c]\ni: [&a 1, *a]\nbase: &b [p, q, r]\nr: *b\nl: [*a]\n";

/// A key that is an alias node matches no index; the anchored node it stands for still does.
#[test]
fn an_alias_key_matches_no_index_8266() -> Result<()> {
    for (filter, expected) in [
        (".i[1] as $k | .s | omit([$k])", "[\"a\",\"b\",\"c\"]\n"),
        (".i[1] as $k | .s | omit([($k)])", "[\"a\",\"b\",\"c\"]\n"),
        (".i[0] as $k | .s | omit([$k])", "[\"a\",\"c\"]\n"),
        (".l as $k | .s | omit($k)", "[\"a\",\"b\",\"c\"]\n"),
        (".i as $k | .s | omit($k)", "[\"a\",\"c\"]\n"),
        (".i as $l | .s | omit([$l[1]])", "[\"a\",\"b\",\"c\"]\n"),
        (".i as $l | .s | omit([$l[0]])", "[\"a\",\"c\"]\n"),
        (
            ".i as $l | 1 as $j | .s | omit([$l[$j]])",
            "[\"a\",\"b\",\"c\"]\n",
        ),
        // A key computed from the variable is no node of the document's: unchanged.
        (
            ".i[1] as $k | .s | omit([$k | tostring])",
            "[\"a\",\"b\",\"c\"]\n",
        ),
        (".s | omit([.[0]])", "[\"a\",\"b\",\"c\"]\n"),
        (".s | omit([1, 2])", "[\"a\"]\n"),
    ] {
        let got = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// An index into a variable keeps the node however it is spelled: `$l[1]`, which yq mode parses
/// as the bracket alone in a pipe of one stage (#8053), and the dotted and piped forms.
#[test]
fn an_index_into_a_variable_keeps_the_node_8266() -> Result<()> {
    let doc = "s: [a, b, c]\ni: [&a 1, *a]\nl: [*a]\nm: {k: [&z 0, *z, *a]}\n";
    let (all, without_a, without_b) = (
        "[\"a\",\"b\",\"c\"]\n",
        "[\"b\",\"c\"]\n",
        "[\"a\",\"c\"]\n",
    );
    for (filter, expected) in [
        (".i as $l | .s | omit([($l)[1]])", all),
        (".i as $l | .s | omit([($l[1])])", all),
        (".i as $l | .s | omit([$l[-1]])", all),
        (".l as $l | .s | omit([$l[0]])", all),
        (".i as $l | .s | omit([$l.[1]])", all),
        (".i as $l | .s | omit([$l.[0]])", without_b),
        (".i as $l | 1 as $j | .s | omit([$l.[$j]])", all),
        (".i as $l | .s | omit([$l | .[1]])", all),
        (".i as $l | .s | omit([($l | .[1])])", all),
        (".i as $l | .s | omit([($l | .[0])])", without_b),
        (".i[1] as $k | .s | omit([[$k][0]])", all),
        // Two brackets in a row, each a pipe of one stage.
        (".m as $m | .s | omit([$m[\"k\"][0]])", without_a),
        (".m as $m | .s | omit([$m[\"k\"][1]])", all),
        (".m as $m | .s | omit([$m[\"k\"][2]])", all),
        (".m as $m | .s | omit([$m.k[1]])", all),
        (".m as $m | .s | omit([$m.k.[0]])", without_a),
        // A list of more than the variable's node, and a sum over it.
        (".i as $l | .s | omit([$l[0], 2])", "[\"a\"]\n"),
        (".i as $l | .s | omit([$l[0] + 2])", all),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// yq's `omit` leaves an alias node alone, whatever it lists — including computed lists and `|=`.
#[test]
fn omit_on_an_alias_keeps_every_item_8266() -> Result<()> {
    for (filter, expected) in [
        (".r | omit([0])", "[\"p\",\"q\",\"r\"]\n"),
        (".r | omit([(length - 1)])", "[\"p\",\"q\",\"r\"]\n"),
        (".r | omit([length - 1])", "[\"p\",\"q\",\"r\"]\n"),
        (".r | omit([0, 1])", "[\"p\",\"q\",\"r\"]\n"),
        (".r | omit([])", "[\"p\",\"q\",\"r\"]\n"),
        (".i[1] as $k | .r | omit([$k])", "[\"p\",\"q\",\"r\"]\n"),
        (".r | omit([0]) | . style=\"flow\"", "[\"p\",\"q\",\"r\"]\n"),
        // Not an alias: the item goes.
        (".base | omit([0])", "[\"q\",\"r\"]\n"),
        (".l | omit([0])", "[]\n"),
    ] {
        let got = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    // The keys are still evaluated, and raise.
    let (_, code) = run_yq_stdin(".r | omit(error(\"x\"))", DOC, JSON)?;
    assert_eq!(code, 1);
    Ok(())
}

/// `|=` forms over anchors and aliases, both sequences and mappings.
#[test]
fn update_omit_over_anchors_and_aliases_8266() -> Result<()> {
    let seq_doc = "base: &b [p, q, r]\nr: *b\n";
    let unchanged_json = "{\"base\":[\"p\",\"q\",\"r\"],\"r\":[\"p\",\"q\",\"r\"]}\n";
    for (filter, expected) in [
        (".base |= omit([0]) | .r", "[\"q\",\"r\"]\n"),
        (".base |= omit([0]) | .base", "[\"q\",\"r\"]\n"),
        (".r |= omit([0])", unchanged_json),
        (".r |= omit([(length - 1)])", unchanged_json),
        (".r |= omit([0]) | .r", "[\"p\",\"q\",\"r\"]\n"),
        ("with(.r; omit([0]))", unchanged_json),
        (".r |= (omit([0]) | omit([1]))", unchanged_json),
        (
            ".r |= (omit([0]) | omit([1])) | .r",
            "[\"p\",\"q\",\"r\"]\n",
        ),
    ] {
        let got = run_yq_stdin(filter, seq_doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    assert_eq!(
        run_yq_stdin(".base |= omit([0])", seq_doc, &[])?,
        ("base: &b [q, r]\nr: *b\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(".r |= omit([0])", seq_doc, &[])?,
        ("base: &b [p, q, r]\nr: *b\n".to_string(), 0)
    );
    let (_, code) = run_yq_stdin(".r |= omit(error(\"x\"))", seq_doc, JSON)?;
    assert_eq!(code, 1);

    let map_doc = "base: &b {p: 1, q: 2}\nr: *b\n";
    for (filter, expected) in [
        (".r | omit([\"p\"])", "{\"p\":1,\"q\":2}\n"),
        (
            ".r |= omit([\"p\"])",
            "{\"base\":{\"p\":1,\"q\":2},\"r\":{\"p\":1,\"q\":2}}\n",
        ),
        (".base |= omit([\"p\"]) | .r", "{\"q\":2}\n"),
    ] {
        let got = run_yq_stdin(filter, map_doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// `--eval-all` and multi-candidate pipes evaluate `omit`'s keys once over the context list.
#[test]
fn eval_all_and_list_omit_keys_8266() -> Result<()> {
    let multi = "s: [a, b, c]\n---\ns: [w, x, y, z]\n---\ns: [only]\n";
    for (filter, expected) in [
        (
            ".s | omit([(length - 1)])",
            "[\"a\",\"b\"]\n[\"w\",\"x\",\"z\"]\n[\"only\"]\n",
        ),
        (
            ".s | omit([length - 1])",
            "[\"a\",\"b\"]\n[\"w\",\"x\",\"z\"]\n[\"only\"]\n",
        ),
        (
            ".s |= omit([(length - 1)])",
            "{\"s\":[\"a\",\"b\"]}\n{\"s\":[\"w\",\"x\",\"y\"]}\n{\"s\":[]}\n",
        ),
        ("select(false) | omit([0])", ""),
    ] {
        let got = run_yq_stdin(filter, multi, EA_JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    let (_, stderr, code) =
        run_yq_stdin_with_stderr("select(false) | omit(error(\"e\"))", multi, EA_JSON)?;
    assert_eq!(code, 1);
    assert_eq!(stderr, "Error: e\n");

    let root_seqs = "[10, 20, 30]\n---\n[40, 50]\n---\n[70, 80, 90, 100]\n";
    assert_eq!(
        run_yq_stdin("omit([(length - 1)])", root_seqs, EA_JSON)?,
        ("[10]\n[40]\n[70]\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(
            "omit([(length - 1)]) | [.]",
            "[10, 20, 30]\n---\n[40, 50]\n",
            EA_JSON,
        )?,
        ("[[10],[40]]\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(
            "omit(.l)",
            "a: 1\nb: 2\ni: &k a\nl: [*k]\n---\na: 10\nb: 20\nl: [b]\n",
            EA_JSON,
        )?,
        (
            "{\"a\":1,\"b\":2,\"i\":\"a\",\"l\":[\"a\"]}\n{\"a\":10,\"b\":20,\"l\":[\"b\"]}\n"
                .to_string(),
            0
        )
    );

    let maps = "m: {a: 1, b: 2}\n---\nm: {b: 3, a: 4}\n";
    assert_eq!(
        run_yq_stdin(".m | omit([(keys | .[0])])", maps, EA_JSON)?,
        ("{\"b\":2}\n{\"b\":3}\n".to_string(), 0)
    );

    // Non-`ea` multi-candidate pipes also evaluate `omit`'s keys once over the context list.
    assert_eq!(
        run_yq_stdin(
            "(.a, .b) | omit([(length - 1)])",
            "a: [1, 2, 3]\nb: [10, 20, 30, 40]\n",
            JSON,
        )?,
        ("[1,2]\n[10,20,40]\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(
            ".[] | omit([(length - 1)])",
            "[[1, 2, 3], [10, 20, 30, 40]]\n",
            JSON,
        )?,
        ("[1,2]\n[10,20,40]\n".to_string(), 0)
    );
    Ok(())
}

/// Styled and commented computed keys inside `omit(...)` succeed (and still validate `style`).
#[test]
fn styled_and_commented_keys_in_omit_8266() -> Result<()> {
    let doc = "s: [a, b, c]\nm: {a: 1, b: 2, 1: x}\n";
    for (filter, expected) in [
        (".s | omit([(1 | . style = \"double\")])", "[\"a\",\"c\"]\n"),
        (
            ".s | omit([(1 | . style |= \"double\")])",
            "[\"a\",\"c\"]\n",
        ),
        (
            ".s | omit([(1 | . style = (\"double\", \"bogus\"))])",
            "[\"a\",\"c\"]\n",
        ),
        (
            ".s | omit([(1 | . style |= (\"double\", \"bogus\"))])",
            "[\"a\",\"c\"]\n",
        ),
        (
            ".s | omit([(1 | . style = select(false))])",
            "[\"a\",\"c\"]\n",
        ),
        (
            ".s | omit([(0 | . line_comment = \"c\")])",
            "[\"b\",\"c\"]\n",
        ),
        (
            ".s | omit([(0 | . head_comment = \"h\")])",
            "[\"b\",\"c\"]\n",
        ),
        (
            ".s | omit([(0 | . foot_comment = \"f\")])",
            "[\"b\",\"c\"]\n",
        ),
        (".s | omit([(0 | . comments = \"x\")])", "[\"b\",\"c\"]\n"),
        (".s | omit([(0 | . anchor = \"z\")])", "[\"b\",\"c\"]\n"),
        (
            ".s | omit([(1 | . alias = \"x\")])",
            "[\"a\",\"b\",\"c\"]\n",
        ),
        (".s | omit([(1 | . alias = \"\")])", "[\"a\",\"c\"]\n"),
        (".s | omit([(1 | . alias = null)])", "[\"a\",\"b\",\"c\"]\n"),
        (".s | omit([(1 | . alias |= .)])", "[\"a\",\"b\",\"c\"]\n"),
        (
            ".s | omit([(1 | . alias = select(false))])",
            "[\"a\",\"c\"]\n",
        ),
        (
            ".m | omit([(\"a\" | . alias = \"x\")])",
            "{\"a\":1,\"b\":2,\"1\":\"x\"}\n",
        ),
        (
            ".m | omit([(\"a\" | . alias = \"\")])",
            "{\"b\":2,\"1\":\"x\"}\n",
        ),
        (
            ".s | omit([(1 | . style = \"double\" | . line_comment = \"c\")])",
            "[\"a\",\"c\"]\n",
        ),
        (
            ".s | omit([(0x0 | . style = \"double\")])",
            "[\"a\",\"b\",\"c\"]\n",
        ),
        (
            ".s |= omit([(1 | . style = \"double\")]) | .s",
            "[\"a\",\"c\"]\n",
        ),
        (
            ".s |= omit([(0 | . line_comment = \"c\")]) | .s",
            "[\"b\",\"c\"]\n",
        ),
        (
            ".m | omit([(\"a\" | . style = \"double\")])",
            "{\"b\":2,\"1\":\"x\"}\n",
        ),
        (
            ".m | omit([(1 | . style = \"double\")])",
            "{\"a\":1,\"b\":2}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }

    for (filter, want_err) in [
        (
            ".s | omit([(1 | . style = \"bogus\")])",
            "Error: unknown style bogus\n",
        ),
        (
            ".s |= omit([(1 | . style = \"bogus\")])",
            "Error: unknown style bogus\n",
        ),
        (
            ".s | omit([(1 | . style |= .)])",
            "Error: unknown style 1\n",
        ),
        (
            ".s | omit([(1 | . style |= . + \"double\")])",
            "Error: unknown style 1double\n",
        ),
        (
            ".s | omit([(1 | . style = (\"bogus\", \"double\"))])",
            "Error: unknown style bogus\n",
        ),
        (".s | omit([(1 | . style = error(\"x\"))])", "Error: x\n"),
        (
            ".s | omit([(0 | . line_comment = error(\"x\"))])",
            "Error: x\n",
        ),
        (".s | omit([(1 | . alias = error(\"e\"))])", "Error: e\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, JSON)?;
        assert_eq!(stdout, "", "{filter}");
        assert_eq!(stderr, want_err, "{filter}");
        assert_eq!(code, 1, "{filter}");
    }

    let yaml_doc = "s: [a, b, c] # comment on s\n";
    assert_eq!(
        run_yq_stdin(".s |= omit([(1 | . style = \"double\")])", yaml_doc, &[])?,
        ("s: [a, c] # comment on s\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(".s |= omit([(0 | . line_comment = \"c\")])", yaml_doc, &[])?,
        ("s: [b, c] # comment on s\n".to_string(), 0)
    );
    Ok(())
}

/// An alias used as the whole keys list is ignored by `omit` (on sequences and mappings alike),
/// and mixed lists with alias keys keep only the non-alias entries.
#[test]
fn whole_alias_keys_list_and_mixed_lists_8266() -> Result<()> {
    let al_doc = "s: [a, b, c]\nm: {a: 1, b: 2}\nal: &al [0, 1]\nal_ref: *al\nmal: &mal [a]\nmal_ref: *mal\n";
    for (filter, expected) in [
        (".al_ref as $a | .s | omit($a)", "[\"a\",\"b\",\"c\"]\n"),
        (".al as $a | .s | omit($a)", "[\"c\"]\n"),
        (
            ".al_ref as $a | .s |= omit($a) | .s",
            "[\"a\",\"b\",\"c\"]\n",
        ),
        (".mal_ref as $a | .m | omit($a)", "{\"a\":1,\"b\":2}\n"),
        (".mal as $a | .m | omit($a)", "{\"b\":2}\n"),
    ] {
        let got = run_yq_stdin(filter, al_doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }

    assert_eq!(
        run_yq_stdin(
            "omit(.al_ref)",
            "a: 1\nb: 2\nal: &al [a]\nal_ref: *al\n",
            JSON,
        )?,
        (
            "{\"a\":1,\"b\":2,\"al\":[\"a\"],\"al_ref\":[\"a\"]}\n".to_string(),
            0
        )
    );

    let map_alias_keys = "mm: {x: 1, y: 2}\nma: [&k x, *k]\n";
    for (filter, expected) in [
        (".ma[1] as $k | .mm | omit([$k])", "{\"x\":1,\"y\":2}\n"),
        (".ma[0] as $k | .mm | omit([$k])", "{\"y\":2}\n"),
        (".ma[1] as $k | .mm | omit([$k, \"y\"])", "{\"x\":1}\n"),
        (
            ".ma[1] as $k | {\"a\": [$k, \"y\"]} as $m | .mm | omit($m.a)",
            "{\"x\":1}\n",
        ),
    ] {
        let got = run_yq_stdin(filter, map_alias_keys, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }

    // Typed mapping literal keys on mappings (tag + text matching on keys and values).
    assert_eq!(
        run_yq_stdin(".m | omit({\"0x0\": 1})", "m: {0x0: a, k: b}\n", JSON)?,
        ("{\"0x0\":\"a\",\"k\":\"b\"}\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(
            ".m | omit({\"0x0\": 0x0})",
            "m: {0x0: a, \"0x0\": c, k: b}\n",
            JSON,
        )?,
        ("{\"k\":\"b\"}\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(".m | omit({\"a\": \"k\"})", "m: {0x0: a, k: b}\n", JSON)?,
        ("{\"0x0\":\"a\"}\n".to_string(), 0)
    );

    // Mixed computed lists containing an alias key alongside literals or computed indices.
    for (filter, expected) in [
        (".i[1] as $k | .s | omit([$k, 0])", "[\"b\",\"c\"]\n"),
        (".i[1] as $k | .s | omit([0, $k, 2])", "[\"b\"]\n"),
        (
            ".i as $l | .s | omit([$l[1], length - 1])",
            "[\"a\",\"b\"]\n",
        ),
    ] {
        let got = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// Non-array keys, optional indices, pipes ending in `.`, constructed variable bindings, and `|=`
/// with alias keys all match live yq v4.53.3.
#[test]
fn non_array_optional_pipe_dot_and_constructed_bindings_8266() -> Result<()> {
    let (all, without_b, without_a) = (
        "[\"a\",\"b\",\"c\"]\n",
        "[\"a\",\"c\"]\n",
        "[\"b\",\"c\"]\n",
    );
    for (filter, expected) in [
        // Bare non-array / scalar / object / empty keys.
        (".i as $l | .s | omit($l[1])", all),
        (".i as $l | .s | omit($l[0])", all),
        (".s | omit(1)", all),
        (".s | omit(\"a\")", all),
        (".s | omit(null)", all),
        (".s | omit({\"a\": 1})", without_b),
        (".s | omit(select(false))", all),
        // Nested array elements are never flattened into key lists.
        (".i[0] as $k | .s | omit([[$k]])", all),
        // Optional indices and pipes ending in `.`.
        (".i as $l | .s | omit([$l[1]?])", all),
        (".i as $l | .s | omit([$l[0]?])", without_b),
        (".i as $l | .s | omit([$l[99]?])", all),
        (".i as $l | .s | omit([($l | .[1] | .)])", all),
        (".i as $l | .s | omit([($l | .[0] | .)])", without_b),
        (".i[1] as $k | .s | omit([($k | .)])", all),
        // Variables bound to constructed values.
        ("[.i] as $l | .s | omit([$l[0][1]])", all),
        ("[.i] as $l | .s | omit([$l[0][0]])", without_b),
        ("{\"k\": .i} as $m | .s | omit([$m.k[1]])", all),
        ("{\"k\": .i} as $m | .s | omit([$m.k[0]])", without_b),
        (".i[1] as $k | [$k] as $l | .s | omit($l)", all),
        (".i[0] as $k | [$k] as $l | .s | omit($l)", without_b),
        (".i[1] as $k | [$k, 0] as $l | .s | omit($l)", without_a),
        (
            ".i[1] as $k | [[$k, 0]] as $l | .s | omit($l[0])",
            without_a,
        ),
        (
            ".i[1] as $k | {\"a\": [$k, 0]} as $m | .s | omit($m.a)",
            without_a,
        ),
        // `|=` variants over all of the above.
        (".i as $l | .s |= omit([$l[1]]) | .s", all),
        (".i as $l | .s |= omit([$l[0]]) | .s", without_b),
        (".i[1] as $k | .s |= omit([$k, 0]) | .s", without_a),
        (".i as $l | .s |= omit([$l[1]?]) | .s", all),
        (".i as $l | .s |= omit([($l | .[1] | .)]) | .s", all),
        ("[.i] as $l | .s |= omit([$l[0][1]]) | .s", all),
        ("[.i] as $l | .s |= omit([$l[0][0]]) | .s", without_b),
        ("{\"k\": .i} as $m | .s |= omit([$m.k[1]]) | .s", all),
        (".i[1] as $k | [$k] as $l | .s |= omit($l) | .s", all),
        (".i[0] as $k | [$k] as $l | .s |= omit($l) | .s", without_b),
        (
            ".i[1] as $k | {\"a\": [$k, 0]} as $m | .s |= omit($m.a) | .s",
            without_a,
        ),
    ] {
        let got = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    assert_eq!(
        run_yq_stdin(".s | omit([[.[0]]])", "s: [0, 1, 2]\n", JSON)?,
        ("[0,1,2]\n".to_string(), 0)
    );
    Ok(())
}

/// Index-exact presentation for root computed `omit`, `omit([])`, and `|=` updates.
#[test]
fn omit_presentation_is_index_exact_8266() -> Result<()> {
    let flow_root = "[a, b, c] # line\n";
    for (filter, expected) in [
        ("omit([(length - 1)])", "[a, b] # line\n"),
        ("omit([])", "[a, b, c] # line\n"),
        ("omit([(1 | . style = \"double\")])", "[a, c] # line\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, flow_root, &[])?,
            (expected.to_string(), 0),
            "{filter}"
        );
    }

    let block_root = "# head\n- x # c0\n- y # c1\n- z # c2\n";
    assert_eq!(
        run_yq_stdin("omit([(length - 1)])", block_root, &[])?,
        ("# head\n- x # c0\n- y # c1\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin("omit([])", block_root, &[])?,
        (block_root.to_string(), 0)
    );

    let nested = "s: [a, b, c] # comment on s\n";
    assert_eq!(
        run_yq_stdin(".s | omit([])", nested, &[])?,
        ("[a, b, c] # comment on s\n".to_string(), 0)
    );
    assert_eq!(
        run_yq_stdin(".s |= omit([(length - 1)])", nested, &[])?,
        ("s: [a, b] # comment on s\n".to_string(), 0)
    );
    Ok(())
}

/// jq mode keeps its own index and argument rules (negative wrap, non-array/empty errors).
#[test]
fn jq_mode_is_unchanged_8266() -> Result<()> {
    let got = run_jq_stdin(".s | omit([-1])", "{\"s\":[\"a\",\"b\",\"c\"]}", &["-c"])?;
    assert_eq!(got, ("[\"a\",\"b\"]\n".to_string(), 0));
    let (_, code) = run_jq_stdin(".s | omit(1)", "{\"s\":[\"a\",\"b\",\"c\"]}", &["-c"])?;
    assert_ne!(code, 0);
    let (_, code) = run_jq_stdin(".s | omit(empty)", "{\"s\":[\"a\",\"b\",\"c\"]}", &["-c"])?;
    assert_ne!(code, 0);
    Ok(())
}
