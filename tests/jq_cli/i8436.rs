//! #8436: `del(f1, f2)` and `(f1, f2) |= empty` through a slice key holding a NaN (`.[$s]` with
//! `$s` a `{"start":nan,"end":1}` descriptor) lost jq's grouping by identity. jq runs both through
//! `delpaths`, which sorts the paths and groups them into runs by `jv_equal`, and `jv_equal` finds
//! a NaN-holding descriptor equal only to the same allocation: `.[$s]` and `.[$s][0]` are one run,
//! whose shorter path deletes the key (`[[1],2] | del(.[$s], .[$s][0])` is `[2]`). succinctly
//! rebuilt the descriptor from its bounds at each path, so the two were two runs (`[]`).
//!
//! The descriptor now rides the path on its own handle, and the delete trie sets aside a match set
//! through one for `delpaths`' own sort and runs, as #8412 does for an array key. Where jq's sort
//! puts the longer path first, jq 1.7.1 aborts (`Assertion failed ... delpaths_sorted`, exit 134);
//! these routes give #8385's catchable refusal there (`docs/compliance/jq/limitations.md`).
//!
//! Every row runs through `i8310::check`: on the call machine, with every document read through its
//! index (a row with an input), on the plain CLI route and on the shipped evaluators; the rows with
//! the `([1] | .[(null|.):2] = []) as $qq |` prefix take path mode. Every expected answer was
//! captured from `/usr/bin/jq` (1.7.1, macOS arm64), but those of the rows jq aborts on.

use anyhow::Result;

use super::i8310::check;

/// The issue's rows on every route, the reversed orders, and the shapes around them.
#[test]
fn a_slice_key_holding_a_nan_is_one_run_by_its_handle_8436() -> Result<()> {
    check(&[
        // The issue's rows.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s], .[$s][0])) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s], .[$s][[1]])) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s], .[$s][[1]]) |= empty) catch .", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s][0], .[$s])) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s][[1]], .[$s])) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // The reversed `|= empty`. jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s][0], .[$s]) |= empty) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s][[1]], .[$s]) |= empty) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // Around them.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s], .[$s][0], .[$s][0])) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s][0], .[$s][0])) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s], .[1])) catch .", "", "[]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[0], .[$s][0])) catch .", "", "[]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s][] | select(. == 1)) |= empty) catch .", "", "[[1],2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try (delpaths([[$s],[$s,0]])) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try ([paths]) catch .", "", "[[0],[0,0],[1]]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s], .[$s][0]) |= 5) catch .", "", "\"A slice of an array can only be assigned another array\"\n", "", 0),
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s], .[$s][0])) catch .", "[[1],2]", "[2]\n", "", 0),
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s], .[$s][[1]])) catch .", "[[1],2]", "[2]\n", "", 0),
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s], .[$s][0]) |= empty) catch .", "[[1],2]", "[2]\n", "", 0),
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s], .[$s][[1]]) |= empty) catch .", "[[1],2]", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s][0], .[$s])) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s][[1]], .[$s])) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s][0], .[$s]) |= empty) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s][[1]], .[$s]) |= empty) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s], .[$s][0])) catch .", "", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s], .[$s][[1]])) catch .", "", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s], .[$s][[1]]) |= empty) catch .", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s][0], .[$s])) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try (del(.[$s][[1]], .[$s])) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s][0], .[$s]) |= empty) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | try ((.[$s][[1]], .[$s]) |= empty) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s], .[$s][0])) catch .", "[[1],2]", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s], .[$s][[1]])) catch .", "[[1],2]", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s], .[$s][0]) |= empty) catch .", "[[1],2]", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s], .[$s][[1]]) |= empty) catch .", "[[1],2]", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s][0], .[$s])) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try (del(.[$s][[1]], .[$s])) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s][0], .[$s]) |= empty) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("([1] | .[(null|.):2] = []) as $qq | . as $in | {\"start\":nan,\"end\":1} as $s | $in | try ((.[$s][[1]], .[$s]) |= empty) catch .", "[[1],2]", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // Optional and alternative forms. jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | [del(.[$s][0], .[$s])?]", "", "[]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | [del(.[$s], .[$s][0])?]", "", "[[2]]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | (del(.[$s][0], .[$s]) // \"alt\")", "", "", "jq: error (at <unknown>): delpaths: a path ends at a key that a longer path sorted before it continues past\n", 5),
        // Uncaught, where the write door spells the resolved paths back as keys.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | del(.[$s], .[$s][0])", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | (.[$s], .[$s][0]) |= empty", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [[[1],2] | del(.[$s], .[$s][0])]", "", "[[2]]\n", "", 0),
        (". as $in | {\"start\":nan,\"end\":1} as $s | $in | del(.[$s], .[$s][0])", "[[1],2]", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [[1],2] | del(.[$s], .[$s][0])", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | del(.[$s][0], .[$s])", "", "", "jq: error (at <unknown>): delpaths: a path ends at a key that a longer path sorted before it continues past\n", 5),
        ("{\"start\":nan,\"end\":1} as $s | [[1],2] | del(.[$s], .[$s][[1]])", "", "[2]\n", "", 0),
        // Two descriptors built apart are two runs.
        ("{\"start\":nan,\"end\":1} as $s | {\"start\":nan,\"end\":1} as $t | [[1],2] | try del(.[$s], .[$t][0]) catch .", "", "[]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | {\"start\":nan,\"end\":1} as $t | [[1],2] | try del(.[$t][0], .[$s]) catch .", "", "[]\n", "", 0),
        ("[[1],2] | try del(.[{\"start\":nan,\"end\":1}], .[{\"start\":nan,\"end\":1}][0]) catch .", "", "[]\n", "", 0),
        // A NaN end, a reordered descriptor, an extra key, a parsed NaN.
        ("{\"start\":0,\"end\":nan} as $s | [[1],2] | try del(.[$s], .[$s][0]) catch .", "", "[]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":0,\"end\":nan} as $s | [[1],2] | try del(.[$s][0], .[$s]) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("{\"end\":1,\"start\":nan} as $s | [[1],2] | try del(.[$s], .[$s][0]) catch .", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"end\":1,\"start\":nan} as $s | [[1],2] | try ((.[$s][0], .[$s]) |= empty) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("{\"start\":0,\"end\":1,\"x\":nan} as $s | [[1],2] | try del(.[$s], .[$s][0]) catch .", "", "[2]\n", "", 0),
        ("(\"{\\\"start\\\":nan,\\\"end\\\":1}\" | fromjson) as $s | [[1],2] | try del(.[$s], .[$s][0]) catch .", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("(\"{\\\"start\\\":nan,\\\"end\\\":1}\" | fromjson) as $s | [[1],2] | try del(.[$s][0], .[$s]) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        // A descriptor with no NaN, unchanged.
        ("{\"start\":0,\"end\":1} as $s | [[1],2] | try del(.[$s][0], .[$s]) catch .", "", "[2]\n", "", 0),
        // Under a field, and a null parent.
        ("{\"start\":nan,\"end\":1} as $s | try del(.a[$s], .a[$s][0]) catch .", "{\"a\":[[1],2],\"b\":[3]}", "{\"a\":[2],\"b\":[3]}\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | try del(.b, .a[$s][0], .a[$s]) catch .", "{\"a\":[[1],2],\"b\":[3]}", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | try ((.a[$s], .a[$s][0]) |= empty) catch .", "{\"a\":[[1],2],\"b\":[3]}", "{\"a\":[2],\"b\":[3]}\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | null | try del(.[$s], .[$s][0]) catch .", "", "null\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [[1,2],[3],4] | try del(.[$s][0], .[$s]) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
    ])
}
