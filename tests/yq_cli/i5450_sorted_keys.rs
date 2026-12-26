//! #5450: `sort`, `sort_by`, `unique` and `unique_by` after `keys` or `to_entries | map(.key)`
//! keep each key's quoting, anchor, tag, head comment and foot comment. Every expected output but
//! the last two conservative-decline rows was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "\"c\": 1\n# foot of c\n\n&z 'a': 2 # va\n# head b\n!foo \"b\": 3\n";

fn check(input: &str, filter: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!((out.as_str(), code), (want, 0), "`{filter}`");
    Ok(())
}

#[test]
fn test_sorted_keys_keep_key_presentation_5450() -> Result<()> {
    let sorted = "- &z 'a'\n# head b\n- !foo \"b\"\n- \"c\"\n# foot of c\n";
    let unique = "- \"c\"\n# foot of c\n\n- &z 'a'\n# head b\n- !foo \"b\"\n";
    for read in ["keys", "to_entries | map(.key)"] {
        check(DOC, &format!("{read} | sort"), sorted)?;
        check(DOC, &format!("{read} | sort_by(.)"), sorted)?;
        check(DOC, &format!("{read} | unique"), unique)?;
        check(DOC, &format!("{read} | unique_by(.)"), unique)?;
    }
    let nested = "a:\n  \"b\": 1\n  'a': 2\n";
    check(nested, ".a | keys | sort", "- 'a'\n- \"b\"\n")?;
    check(nested, ".a | keys | unique | reverse", "- 'a'\n- \"b\"\n")?;
    check(nested, ".a | keys | sort | .[0:1]", "- 'a'\n")
}

/// The same replay orders the scalar value lists read through `to_entries`.
#[test]
fn test_sorted_values_keep_item_presentation_5450() -> Result<()> {
    check(
        "x: \"c\" # lc\ny: &q 'b' # lb\n",
        "to_entries | map(.value) | sort",
        "- &q 'b' # lb\n- \"c\" # lc\n",
    )
}

/// `sort` reorders the source list's own node, anchor and custom tag included; `unique` answers a
/// new sequence.
#[test]
fn test_entry_value_list_keeps_or_drops_its_anchor_and_tag_5450() -> Result<()> {
    for (mark, unique_mark) in [("&l", ""), ("!foo", "!!seq "), ("&l !foo", "!!seq ")] {
        let doc = format!("a: {mark} [\"c\", 'b'] # lc\n");
        for sort in ["sort", "sort_by(.)"] {
            check(
                &doc,
                &format!("to_entries | .[0].value | {sort}"),
                &format!("{mark} ['b', \"c\"] # lc\n"),
            )?;
        }
        for unique in ["unique", "unique_by(.)"] {
            check(
                &doc,
                &format!("to_entries | .[0].value | {unique}"),
                &format!("{unique_mark}[\"c\", 'b'] # lc\n"),
            )?;
        }
    }
    Ok(())
}

/// Repeated string keys and duplicate scalar values keep each item's exact provenance through
/// `sort`, `sort_by`, `unique`, and `unique_by` (yq v4.53.3, #5450).
#[test]
fn test_sorted_duplicate_keys_and_values_keep_presentation_5450() -> Result<()> {
    let dk = "\"b\": 1\n'a': 2\n'b': 3\n";
    let (s, u) = ("- 'a'\n- \"b\"\n- 'b'\n", "- \"b\"\n- 'a'\n");
    for read in ["keys", "to_entries | map(.key)"] {
        for (op, w) in [
            ("sort", s),
            ("sort_by(.)", s),
            ("unique", u),
            ("unique_by(.)", u),
        ] {
            check(dk, &format!("{read} | {op}"), w)?;
        }
    }
    let dv = "x: \"b\" # c1\ny: 'a' # c2\nz: 'b' # c3\n";
    let tg = "!foo \"b\": 1\n'b': 2\n";
    let mx = "x: \"1\" # c1\ny: 1 # c2\n";
    let mvs = "to_entries | map(.value) | sort";
    let mvu = "to_entries | map(.value) | unique";
    let v0s = "to_entries | .[0].value | sort";
    let v0u = "to_entries | .[0].value | unique";
    for (doc, f, want) in [
        (dk, "keys | reverse | unique", "- 'b'\n- 'a'\n"),
        ("\"a\": 1\na: 2\n", "keys | sort", "- \"a\"\n- a\n"),
        ("\"a\": 1\na: 2\n", "keys | unique", "- \"a\"\n"),
        (tg, "keys | sort", "- !foo \"b\"\n- 'b'\n"),
        (tg, "keys | unique", "- !foo \"b\"\n"),
        (dv, mvs, "- 'a' # c2\n- \"b\" # c1\n- 'b' # c3\n"),
        (dv, mvu, "- \"b\" # c1\n- 'a' # c2\n"),
        ("a: [\"b\", 'a', 'b']\n", v0s, "['a', \"b\", 'b']\n"),
        ("a: [\"b\", 'a', 'b']\n", v0u, "[\"b\", 'a']\n"),
        ("x: 1 # c1\ny: 1 # c2\n", mvs, "- 1 # c1\n- 1 # c2\n"),
        ("x: 1 # c1\ny: 1 # c2\n", mvu, "- 1 # c1\n"),
        (mx, mvs, "- \"1\" # c1\n- 1 # c2\n"),
        (mx, mvu, "- \"1\" # c1\n"),
        // Declined rather than misattributing: mixed-type key, alias, and spelled duplicates.
        ("\"1\": 1\n1: 2\n", "keys | sort", "- \"1\"\n- 1\n"),
        (
            "x: &a \"b\" # c1\ny: *a # c2\n",
            "to_entries | map(.value) | sort_by(.)",
            "- b\n- b\n",
        ),
        (
            "x: !!bool maybe # c1\ny: !!bool nope # c2\n",
            "to_entries | map(.value) | sort_by(.)",
            "- false\n- false\n",
        ),
    ] {
        check(doc, f, want)?;
    }
    Ok(())
}
