//! #5450: `map(key)` and `[.[] | key]` keep key-node presentation across follow-up stages,
//! comments, flow/tagged mappings, and single-document `--eval-all` (yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin;

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
    }
    Ok(())
}

fn eq(inp: &str, fl: &[&str], f: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(f, inp, fl)?;
    assert_eq!((out.as_str(), code), (want, 0), "{fl:?} `{f}`");
    Ok(())
}

fn both(inp: &str, nav: &str, tail: &str, want: &str) -> Result<()> {
    for base in ["map(key)", "[.[] | key]"] {
        eq(inp, &[], &format!("{nav}{base}{tail}"), want)?;
    }
    Ok(())
}

const K: &str = "\"qk\": 1\nk2: 2\n~: 3\n'sq': 4\n1: 5\ntrue: 6\n\"2\": 7\n";

#[test]
fn test_map_key_keeps_each_key_spelling_5450() -> Result<()> {
    let keys = "- \"qk\"\n- k2\n- ~\n- 'sq'\n- 1\n- true\n- \"2\"\n";
    check(
        K,
        &[
            ("map(key)", keys),
            (". | map(key)", keys),
            // The same sequence `[.[] | key]` gives (#5445).
            ("[.[] | key]", keys),
        ],
    )
}

#[test]
fn test_map_key_keeps_a_key_anchor_5450() -> Result<()> {
    check(
        "&ka key: 1\n\"b\": 2\n",
        &[("map(key)", "- &ka key\n- \"b\"\n")],
    )?;
    check(
        "a: &anc # keyc\n  b: 1\nx:\n  - 1 # e0\n  - 2\n\"qk\": 1\nk2: |\n  block\n",
        &[("map(key)", "- a\n- x\n- \"qk\"\n- k2\n")],
    )
}

/// What `map(key)` did before and still does: a value read off the sequence, a sequence's
/// indexes, an empty mapping, and a scalar or `null` that `map` never iterates.
#[test]
fn test_map_key_other_inputs_5450() -> Result<()> {
    check(
        "\"a\": 1\n",
        &[("map(key) | .[0]", "a\n"), ("map(key) | length", "1\n")],
    )?;
    check("- a\n- b\n", &[("map(key)", "- 0\n- 1\n")])?;
    check("{}\n", &[("map(key)", "{}\n")])?;
    check("[]\n", &[("map(key)", "[]\n")])?;
    check("5\n", &[("map(key)", "5\n")])?;
    check("null\n", &[("map(key)", "[]\n")])
}

/// A repeated key is listed once by `map(key)`, in yq and here.
#[test]
fn test_map_key_repeated_key_5450() -> Result<()> {
    check("a: 1\na: 2\n", &[("map(key)", "- a\n")])?;
    for t in ["", " | reverse", " | unique"] {
        both("\"a\": 1\n'a': 2\n", "", t, "- 'a'\n")?;
    }
    Ok(())
}

/// Follow-up stages, nested nav, and non-mapping/typed edge cases (yq v4.53.3, #5450).
#[test]
fn test_key_listing_stages_5450() -> Result<()> {
    let o = "\"c\": 1\n\"a\": 2\n'b': 3\n\"a\": 4\n";
    let (fwd, rev, s) = (
        "- \"c\"\n- \"a\"\n- 'b'\n",
        "- 'b'\n- \"a\"\n- \"c\"\n",
        "- \"a\"\n- 'b'\n- \"c\"\n",
    );
    for (t, w) in [
        (" | reverse", rev),
        (" | map(.) | reverse", rev),
        (" | sort", s),
        (" | sort_by(.)", s),
        (" | unique", fwd),
        (" | unique_by(.)", fwd),
        (" | map(.)", fwd),
        (" + [\"z\"]", "- \"c\"\n- \"a\"\n- 'b'\n- z\n"),
    ] {
        both(o, "", t, w)?;
    }
    eq(
        o,
        &[],
        "[\"x\"] + map(key)",
        "- x\n- \"c\"\n- \"a\"\n- 'b'\n",
    )?;
    eq(
        o,
        &[],
        "[\"x\"] + [.[] | key]",
        "- x\n- \"c\"\n- \"a\"\n- 'b'\n",
    )?;
    eq(o, &[], "map(key) | .[0:2]", "- \"c\"\n- \"a\"\n")?;
    eq(o, &[], "[.[] | key] | .[1:]", "- \"a\"\n- 'b'\n")?;
    let n = "a:\n  \"c\": 1\n  'a': 2\n  &z m: 3\n  \"c\": 4\n";
    let nr = "- &z m\n- 'a'\n- \"c\"\n";
    both(n, ".a | ", " | reverse", nr)?;
    both(n, ".a | ", " | sort", "- 'a'\n- \"c\"\n- &z m\n")?;
    both(n, ".a | ", " | unique", "- \"c\"\n- 'a'\n- &z m\n")?;
    both(n, ".a | ", " | map(.)", "- \"c\"\n- 'a'\n- &z m\n")?;
    both(n, ".a | ", " + [\"z\"]", "- \"c\"\n- 'a'\n- &z m\n- z\n")?;
    eq(n, &[], "[.a[] | key] | reverse", nr)?;
    eq(n, &[], ".a | [.[] | key] | .[0]", "c\n")?;
    both("- \"a\"\n- \"c\"\n", "", " | reverse", "- 1\n- 0\n")?;
    let ty = "1: a\n\"2\": b\n~: c\ntrue: d\n";
    eq(ty, &[], "map(key) | reverse", "- true\n- ~\n- \"2\"\n- 1\n")
}

/// Flow style, `!!seq`, anchors/tags, comments, `-o=json`, `-P`, and single-doc `--eval-all`.
#[test]
fn test_key_listing_style_comments_and_ea_5450() -> Result<()> {
    let f = "{\"a\": 1, 'c': 2}\n";
    let fc = "[\"a\", 'c']\n";
    for t in ["", " | sort", " | unique", " | map(.)"] {
        eq(f, &[], &format!("map(key){t}"), fc)?;
    }
    eq(f, &[], "map(key) | reverse", "['c', \"a\"]\n")?;
    eq(f, &[], "map(key) + [\"z\"]", "[\"a\", 'c', z]\n")?;
    eq(f, &[], "[\"x\"] + map(key)", "- x\n- \"a\"\n- 'c'\n")?;
    eq(f, &[], "map(key) | .[0:1]", "- \"a\"\n")?;
    eq(f, &[], "[.[] | key]", "- \"a\"\n- 'c'\n")?;
    eq(f, &[], "[.[] | key] | reverse", "- 'c'\n- \"a\"\n")?;
    let tg = "!m\n\"c\": 1\n'a': 2\n";
    for (tail, w) in [
        ("", "!!seq\n- \"c\"\n- 'a'\n"),
        (" | unique", "!!seq\n- \"c\"\n- 'a'\n"),
        (" | reverse", "!!seq\n- 'a'\n- \"c\"\n"),
        (" | sort", "!!seq\n- 'a'\n- \"c\"\n"),
        (" + [\"z\"]", "!!seq\n- \"c\"\n- 'a'\n- z\n"),
        (" | .[0:1]", "- \"c\"\n"),
    ] {
        eq(tg, &[], &format!("map(key){tail}"), w)?;
    }
    let at = "&ka \"a\": 1\n!t b: 2\n!!str 1: 3\n";
    both(at, "", "", "- &ka \"a\"\n- !t b\n- !!str 1\n")?;
    both(at, "", " | unique", "- &ka \"a\"\n- !t b\n- !!str 1\n")?;
    both(at, "", " | reverse", "- !!str 1\n- !t b\n- &ka \"a\"\n")?;
    eq(
        at,
        &[],
        "map(key) | sort",
        "- !!str 1\n- &ka \"a\"\n- !t b\n",
    )?;
    let c1 = "a: 1\n# foot of a\n\"b\": 2\n";
    both(c1, "", "", "- a\n# foot of a\n- \"b\"\n")?;
    both(c1, "", " | reverse", "# foot of a\n- \"b\"\n- a\n")?;
    let c2 = "a: 1\n# foot of a\n\n\"b\": 2\n";
    both(c2, "", "", "- a\n# foot of a\n\n- \"b\"\n")?;
    both(c2, "", " | reverse", "- \"b\"\n- a\n# foot of a\n")?;
    let hf = "# head a\na: 1\n# foot of a\n\"b\": 2\n# foot of b\n";
    both(hf, "", "", "- a\n# foot of a\n- \"b\"\n# foot of b\n")?;
    both(
        hf,
        "",
        " | reverse",
        "# foot of a\n- \"b\"\n# foot of b\n\n- a\n",
    )?;
    both("? a # kc\n: 1\n\"b\": 2\n", "", "", "- a # kc\n- \"b\"\n")?;
    let nc = "a:\n  # head x\n  x: 1\n  # between\n  \"y\": 2\n  # after y\n";
    both(
        nc,
        ".a | ",
        "",
        "# head x\n- x\n# between\n- \"y\"\n# after y\n",
    )?;
    eq(
        nc,
        &[],
        ".a | map(key) | reverse",
        "# between\n- \"y\"\n# after y\n\n# head x\n- x\n",
    )?;
    let b = "\"a\": 1\n'c': 2\n";
    eq(
        b,
        &["-o=json", "-I=0"],
        "map(key) | reverse",
        "[\"c\",\"a\"]\n",
    )?;
    eq(
        b,
        &["-o=json", "-I=0"],
        "[.[] | key] | unique",
        "[\"a\",\"c\"]\n",
    )?;
    eq(b, &["-P"], "map(key) | reverse", "- c\n- a\n")?;
    eq(b, &["-P"], "[.[] | key] | unique", "- a\n- c\n")?;
    let ea = &["--eval-all"];
    eq(b, ea, "map(key)", "- \"a\"\n- 'c'\n")?;
    eq(b, ea, "[.[] | key]", "- \"a\"\n- 'c'\n")?;
    eq(b, ea, "[.[] | key] | unique", "- \"a\"\n- 'c'\n")?;
    eq(b, ea, "map(key) | reverse", "- 'c'\n- \"a\"\n")?;
    eq(b, ea, "map(key) + [\"z\"]", "- \"a\"\n- 'c'\n- z\n")?;
    eq(f, ea, "map(key)", fc)?;
    eq(c1, ea, "map(key)", "- a\n# foot of a\n- \"b\"\n")?;
    let en = "a:\n  \"c\": 1\n  'a': 2\n  &z m: 3\n";
    eq(
        en,
        ea,
        ".a | map(key) | reverse",
        "- &z m\n- 'a'\n- \"c\"\n",
    )?;
    eq(
        en,
        ea,
        ".a | [.[] | key] | unique",
        "- \"c\"\n- 'a'\n- &z m\n",
    )?;
    eq(
        "\"ab\": 1\n'cd': 2\n",
        &[],
        "map(key) | .[0] | .[0:1]",
        "a\n",
    )?;
    eq("!\n\"c\": 1\n'a': 2\n", &[], "map(key)", "- \"c\"\n- 'a'\n")
}
