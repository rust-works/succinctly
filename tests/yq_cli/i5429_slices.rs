//! ADR-0030 P2, slice 5 (#5429): presentation kept through a slice that is not the whole query,
//! `map_values(select(..))`, and a mapping with a repeated key. Every output is captured from yq
//! v4.53.3, and yq reads each one back.
//!
//! - A slice of a document sequence, taken under the presentation gate, carries its elements'
//!   handles, and a slice of that array (or a cut, or the copy past 65,536 elements) keeps them as
//!   the same table from a later start (decision 4).
//! - yq's `map_values(select(c))` is `.[] |= select(c)`, which keeps every member as it was, so
//!   the answer is the input node itself.
//! - An earlier occurrence of a repeated key keeps its own value presentation (decision 3's
//!   occurrence-aligned table, ADR-0027) instead of printing plain, or with the last one's.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

use crate::run_yq_stdin;

/// Run every `(filter, want)` row over `input`; the row names the filter in its failure message.
fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
    }
    Ok(())
}

const SEQ: &str =
    "a:\n  - 1 # one\n  - \"two\" # two\n  - !!str three\n  - &f four # four\n  - 5\n";

const NUM: &str = "# head\nx: 1 # one\ny: 2 # two\nz: &t 3 # three\nw: 0 # zero\n";

const SEQN: &str = "a:\n  - 1 # one\n  - 2 # two\n  - 3 # three\n";

const ALIAS: &str = "m: &m {y: 2}\nc: *m\nd: 5 # dee\n";

const MERGE: &str = "base: &base\n  p: 1 # pee\n  q: \"q\" # queue\nb:\n  <<: *base\n  r: 3 # are\n  q: 'over' # over\n";

const DUP: &str = "k: 1 # first\nj: \"j\" # jay\nk: \"2\" # second\n";

#[test]
fn test_slice_that_is_not_the_whole_query_keeps_presentation_5429() -> Result<()> {
    check(
        SEQ,
        &[
            (
                "(1 as $i | .a[$i:]) as $s | [$s]",
                "- - \"two\" # two\n  - !!str three\n  - &f four # four\n  - 5\n",
            ),
            (
                "(1 as $i | .a[$i:$i+2]) as $s | [$s]",
                "- - \"two\" # two\n  - !!str three\n",
            ),
            (
                "[.a[1:]] | .[0]",
                "- \"two\" # two\n- !!str three\n- &f four # four\n- 5\n",
            ),
            (
                "[.a[1:]] | .[0][1:]",
                "- !!str three\n- &f four # four\n- 5\n",
            ),
            (
                ".a as $a | [$a[1:]]",
                "- - \"two\" # two\n  - !!str three\n  - &f four # four\n  - 5\n",
            ),
            (
                "[.a[1:] | .[1:]]",
                "- - !!str three\n  - &f four # four\n  - 5\n",
            ),
            ("[.a[1:] | .[1:2]]", "- - !!str three\n"),
            (".a[1:] as $s | [$s[1:][1:]]", "- - &f four # four\n  - 5\n"),
        ],
    )
}

#[test]
fn test_map_values_select_keeps_every_member_as_written_5429() -> Result<()> {
    check(
        NUM,
        &[
            (
                "map_values(select(. > 1))",
                "# head\nx: 1 # one\ny: 2 # two\nz: &t 3 # three\nw: 0 # zero\n",
            ),
            (
                "map_values(select(. < 2))",
                "# head\nx: 1 # one\ny: 2 # two\nz: &t 3 # three\nw: 0 # zero\n",
            ),
            (
                "[map_values(select(. > 1))]",
                "- x: 1 # one\n  y: 2 # two\n  z: &t 3 # three\n  w: 0 # zero\n",
            ),
            (
                "map_values(select(. > 1)) as $m | [$m]",
                "- x: 1 # one\n  y: 2 # two\n  z: &t 3 # three\n  w: 0 # zero\n",
            ),
            (
                "[map_values(select(. > 1)), 1]",
                "- x: 1 # one\n  y: 2 # two\n  z: &t 3 # three\n  w: 0 # zero\n- 1\n",
            ),
        ],
    )?;
    check(
        SEQN,
        &[(
            ".a | map_values(select(. > 1))",
            "- 1 # one\n- 2 # two\n- 3 # three\n",
        )],
    )?;
    check(
        ALIAS,
        &[(
            "map_values(select(true))",
            "m: &m {y: 2}\nc: *m\nd: 5 # dee\n",
        )],
    )?;
    check(
        MERGE,
        &[
            (
                "map_values(select(true))",
                "base: &base\n  p: 1 # pee\n  q: \"q\" # queue\nb:\n  !!merge <<: *base\n  r: 3 # are\n  q: 'over' # over\n",
            ),
        ],
    )
}

/// The condition still runs on every member: a comparison yq refuses fails the whole filter.
#[test]
fn test_map_values_select_still_raises_the_condition_error_5429() -> Result<()> {
    let (stdout, code) = run_yq_stdin("map_values(select(. > 1))", "x: 1\ny: \"2\"\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}

/// `-o=json` takes no handle and prints the same members.
#[test]
fn test_map_values_select_json_output_is_unchanged_5429() -> Result<()> {
    let (stdout, code) = run_yq_stdin("map_values(select(. > 1))", NUM, &["-o", "json", "-I0"])?;
    assert_eq!(
        (stdout.as_str(), code),
        ("{\"x\":1,\"y\":2,\"z\":3,\"w\":0}\n", 0)
    );
    Ok(())
}

#[test]
fn test_repeated_key_occurrence_keeps_its_own_presentation_5429() -> Result<()> {
    check(
        DUP,
        &[
            (
                "to_entries",
                "- key: k\n  value: 1 # first\n- key: j\n  value: \"j\" # jay\n- key: k\n  value: \"2\" # second\n",
            ),
            (
                ".j as $j | .",
                "k: 1 # first\nj: \"j\" # jay\nk: \"2\" # second\n",
            ),
            (
                "{\"m\": .}",
                "m:\n  k: 1 # first\n  j: \"j\" # jay\n  k: \"2\" # second\n",
            ),
            (
                ". as $m | [$m]",
                "- k: 1 # first\n  j: \"j\" # jay\n  k: \"2\" # second\n",
            ),
            (
                "[.][0]",
                "k: 1 # first\nj: \"j\" # jay\nk: \"2\" # second\n",
            ),
            (
                "with_entries(.)",
                "k: 1 # first\nj: \"j\" # jay\nk: \"2\" # second\n",
            ),
            (
                "map_values(.)",
                "k: 1 # first\nj: \"j\" # jay\nk: \"2\" # second\n",
            ),
            (
                "map_values(select(true))",
                "k: 1 # first\nj: \"j\" # jay\nk: \"2\" # second\n",
            ),
            (
                "map_values(select(. != \"j\"))",
                "k: 1 # first\nj: \"j\" # jay\nk: \"2\" # second\n",
            ),
        ],
    )
}

/// #5429 review: `+` writes the first entry of a repeated key (ADR-0027) with the right node, so
/// that entry keeps none of the tag, quoting or comment it was written with, even when the new
/// value is equal (#9070); every other writer leaves it as written. `k: !!str 5` would read back as
/// the string "5".
#[test]
fn test_a_write_to_a_shadowed_entry_drops_its_presentation_5429() -> Result<()> {
    // tagged
    check(
        "k: !!str 1 # first\nj: 0\nk: 2\n",
        &[
            (". + {\"k\": 5}", "k: 5\nj: 0\nk: 2\n"),
            (". + {\"k\": \"1\"}", "k: \"1\"\nj: 0\nk: 2\n"),
            (". + {\"j\": 5}", "k: !!str 1 # first\nj: 5\nk: 2\n"),
            (". * {\"k\": 5}", "k: !!str 1 # first\nj: 0\nk: 5\n"),
            (".k = 5", "k: !!str 1 # first\nj: 0\nk: 5\n"),
            (".k |= 5", "k: !!str 1 # first\nj: 0\nk: 5\n"),
            (".k |= . + 1", "k: !!str 1 # first\nj: 0\nk: 3\n"),
            ("del(.j)", "k: !!str 1 # first\nk: 2\n"),
            ("with_entries(.)", "k: !!str 1 # first\nj: 0\nk: 2\n"),
            ("with_entries(.value |= 5)", "k: 5 # first\nj: 5\nk: 5\n"),
            (
                "to_entries",
                "- key: k\n  value: !!str 1 # first\n- key: j\n  value: 0\n- key: k\n  value: 2\n",
            ),
            ("map_values(5)", "k: !!str 1 # first\nj: 5\nk: 5\n"),
        ],
    )?;
    // double-quoted
    check(
        "k: \"1\" # first\nj: 0\nk: 2\n",
        &[
            (". + {\"k\": 5}", "k: 5\nj: 0\nk: 2\n"),
            (". + {\"k\": \"1\"}", "k: \"1\"\nj: 0\nk: 2\n"),
            (". + {\"j\": 5}", "k: \"1\" # first\nj: 5\nk: 2\n"),
            (". * {\"k\": 5}", "k: \"1\" # first\nj: 0\nk: 5\n"),
            (".k = 5", "k: \"1\" # first\nj: 0\nk: 5\n"),
            (".k |= 5", "k: \"1\" # first\nj: 0\nk: 5\n"),
            (".k |= . + 1", "k: \"1\" # first\nj: 0\nk: 3\n"),
            ("del(.j)", "k: \"1\" # first\nk: 2\n"),
            ("with_entries(.)", "k: \"1\" # first\nj: 0\nk: 2\n"),
            ("with_entries(.value |= 5)", "k: 5 # first\nj: 5\nk: 5\n"),
            (
                "to_entries",
                "- key: k\n  value: \"1\" # first\n- key: j\n  value: 0\n- key: k\n  value: 2\n",
            ),
            ("map_values(5)", "k: \"1\" # first\nj: 5\nk: 5\n"),
        ],
    )?;
    // single-quoted
    check(
        "k: 'a' # first\nj: 0\nk: 2\n",
        &[
            (". + {\"k\": 5}", "k: 5\nj: 0\nk: 2\n"),
            (". + {\"k\": \"1\"}", "k: \"1\"\nj: 0\nk: 2\n"),
            (". + {\"j\": 5}", "k: 'a' # first\nj: 5\nk: 2\n"),
            (". * {\"k\": 5}", "k: 'a' # first\nj: 0\nk: 5\n"),
            (".k = 5", "k: 'a' # first\nj: 0\nk: 5\n"),
            (".k |= 5", "k: 'a' # first\nj: 0\nk: 5\n"),
            ("del(.j)", "k: 'a' # first\nk: 2\n"),
            ("with_entries(.)", "k: 'a' # first\nj: 0\nk: 2\n"),
            ("with_entries(.value |= 5)", "k: 5 # first\nj: 5\nk: 5\n"),
            (
                "to_entries",
                "- key: k\n  value: 'a' # first\n- key: j\n  value: 0\n- key: k\n  value: 2\n",
            ),
            ("map_values(5)", "k: 'a' # first\nj: 5\nk: 5\n"),
        ],
    )?;
    Ok(())
}

/// #5429 review: `to_entries` keeps an earlier entry plain when only the live one has a comment.
#[test]
fn test_to_entries_of_a_repeated_key_with_a_plain_shadow_5429() -> Result<()> {
    check(
        "k: 1\nk: 2 # second\n",
        &[(
            "to_entries",
            "- key: k\n  value: 1\n- key: k\n  value: 2 # second\n",
        )],
    )
}

const SEQ3: &str = "a:\n  - 1 # one\n  - \"two\" # two\n  - !!str three\n";

/// A slice of a built sequence shares its table from a later start (decision 4), so every reader
/// of the table goes through `NodeSource::elem_refs`: `to_entries` of a bound one read the table
/// as if it began at the slice and found none, printing `value: two` (review of #9034).
#[test]
fn test_a_slice_of_a_built_sequence_keeps_its_handles_5429() -> Result<()> {
    check(
        SEQ3,
        &[
            (
                "[.a[]] as $b | $b[1:] | to_entries",
                "- key: 0\n  value: \"two\" # two\n- key: 1\n  value: !!str three\n",
            ),
            (
                "[.a[]] | .[1:] | to_entries",
                "- key: 0\n  value: \"two\" # two\n- key: 1\n  value: !!str three\n",
            ),
            (
                "[.a[]] | .[1:] | select(true)",
                "- \"two\" # two\n- !!str three\n",
            ),
            (
                "{\"k\": .a[0], \"j\": .a[1], \"m\": .a[2]} | to_entries | .[1:] | from_entries",
                "j: \"two\" # two\nm: !!str three\n",
            ),
        ],
    )
}

/// #9171: a slice of a built sequence that a construction holds, read back by a later stage,
/// now keeps its elements' handles (yq: `- "two" # two`, `- !!str three`).
#[test]
fn test_a_held_slice_of_a_built_sequence_through_a_stage_keeps_presentation_5429() -> Result<()> {
    check(
        SEQ3,
        &[(
            "[.a[]] as $b | [$b[1:]] | .[0]",
            "- \"two\" # two\n- !!str three\n",
        )],
    )
}

/// `--eval-all` collects the slices of several files with the handles each slice carries, so
/// `[.a[1:]]` over two files prints every element as written, as yq does (main printed them plain).
#[test]
fn test_eval_all_collect_of_a_slice_keeps_presentation_5429() -> Result<()> {
    let mut first = NamedTempFile::new()?;
    write!(
        first,
        "a:\n  - 1 # one\n  - \"two\" # two\n  - !!str three\n"
    )?;
    let mut second = NamedTempFile::new()?;
    write!(second, "a:\n  - 4 # four\n  - \"five\" # five\n")?;
    let (stdout, stderr, code) =
        run_yq_files("[.a[1:]]", &[first.path(), second.path()], &["--eval-all"])?;
    assert_eq!(
        (stdout.as_str(), code),
        (
            "- - \"two\" # two\n  - !!str three\n- - \"five\" # five\n",
            0
        ),
        "stderr: {stderr}"
    );
    Ok(())
}

/// Arms of the new routes that the rows above do not reach, each captured from yq v4.53.3: the
/// condition's error over a sequence stops the walk, a condition that yields several results is
/// not a copy, a document with no presentation answers from the ordinary route, and a slice that
/// holds no presentation (or no element) still prints as yq does under an open gate.
#[test]
fn test_map_values_select_and_slice_edges_match_yq_5429() -> Result<()> {
    let (stdout, code) = run_yq_stdin(
        "map_values(select(error(\"boom\")))",
        "- 1 # one\n- 2\n",
        &[],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 1), "an error over a sequence");
    check(
        "a:\n  - 1 # one\n  - 2\nb: 5\n",
        &[
            (".a | map_values(select(true, false))", "- 1 # one\n- 2\n"),
            ("(.a[1:1]) as $s | [$s]", "- []\n"),
        ],
    )?;
    check(
        "a:\n  - 1\n  - 2\n",
        &[(".a | map_values(select(.))", "- 1\n- 2\n")],
    )?;
    check(
        "a:\n  - 1\n  - 2\nb: 5 # c\n",
        &[("(.a[1:]) as $s | [$s]", "- - 2\n")],
    )
}
