//! #5450: `sort`, `sort_by`, `unique` and `unique_by` after `keys` or `to_entries | map(.key)`
//! keep each key's quoting, anchor, tag, head comment and foot comment. Every expected output but
//! the last test's was captured from yq v4.53.3.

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

/// Succinctly's own output, where yq keeps the quoting: two keys that share a text are not
/// placed by a sort, so none of them can take another's node.
#[test]
fn test_sorted_keys_sharing_a_text_stay_plain_5450() -> Result<()> {
    check(
        "\"b\": 1\n'a': 2\n\"b\": 3\n",
        "keys | sort",
        "- a\n- b\n- b\n",
    )
}
