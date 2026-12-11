//! #8785: a block sequence or mapping under an explicit key (`? key`, for a key with a line break)
//! keeps its first entry on the `:` line only when the entries after it start at the same column.
//! The first entry used to be padded by the indent step alone, so it started at the key's column plus
//! the step while the others started at the key's column rounded up to a multiple of it: a sequence
//! at `-I 3` and above came out with its first dash two columns right of the second, which neither
//! yq nor this reader accepts. yq's layout (v4.53.3): the entry shares the `:` line when at least two
//! columns separate the `:` from the entries, and starts on the next line when only one does.

use anyhow::Result;

use crate::run_yq_stdin;

const KEY: &str = "\" q\\nr\"";

fn yq(input: &str, filter: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(code, 0, "{filter} {args:?}: {out}");
    Ok(out)
}

/// The indentation indicator of the key's block scalar (`|3-`) is not this issue's: yq counts it
/// from column 0, which does not read back at `-I` 4 and above, and #8750 counts it from the
/// owner's column. The layout below it is the issue's, so the digit is masked.
fn masked(out: &str) -> String {
    out.replace("? |1-", "? |D-")
        .replace("? |2-", "? |D-")
        .replace("? |3-", "? |D-")
        .replace("? |4-", "? |D-")
        .replace("? |5-", "? |D-")
}

fn doc(value: &str) -> String {
    format!("[{{\"b\":[{{{KEY}:{value}}}]}}]")
}

/// yq v4.53.3's `-p json -o yaml -I N .` over `doc(value)`, captured per the issue.
#[test]
fn an_explicit_keys_value_starts_where_its_entries_do_8785() -> Result<()> {
    let seq = doc("[\"x\",\"y\"]");
    let map = doc("{\"x\":1,\"y\":2}");
    let rows: [(&str, &str, &str); 6] = [
        (
            "2",
            &seq,
            "- b:\n    - ? |2-\n         q\n        r\n      : - x\n        - y\n",
        ),
        (
            "3",
            &seq,
            "- b:\n   - ? |3-\n       q\n      r\n     :\n      - x\n      - y\n",
        ),
        (
            "4",
            &seq,
            "- b:\n    - ? |4-\n         q\n        r\n      : - x\n        - y\n",
        ),
        (
            "2",
            &map,
            "- b:\n    - ? |2-\n         q\n        r\n      : x: 1\n        y: 2\n",
        ),
        (
            "3",
            &map,
            "- b:\n   - ? |3-\n       q\n      r\n     :\n      x: 1\n      y: 2\n",
        ),
        (
            "4",
            &map,
            "- b:\n    - ? |4-\n         q\n        r\n      : x: 1\n        y: 2\n",
        ),
    ];
    for (step, input, want) in rows {
        for filter in [".", "(.. | select(tag == \"!!str\")) |= ."] {
            assert_eq!(
                masked(&yq(input, filter, &["-p", "json", "-I", step])?),
                masked(want),
                "-I {step} {filter} {input}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_top_level_explicit_key_keeps_its_value_on_the_colon_line_8785() -> Result<()> {
    let input = format!("{{{KEY}:[\"x\",\"y\"]}}");
    assert_eq!(
        masked(&yq(&input, ".", &["-p", "json", "-I", "4"])?),
        masked("? |4-\n     q\n    r\n:   - x\n    - y\n")
    );
    Ok(())
}

/// `-c` shortens a sequence's column only under a simple key: below an explicit key yq keeps the
/// rows above, and writes the key's block scalar from the uncompacted column too.
#[test]
fn compact_sequence_indent_leaves_an_explicit_keys_value_where_it_was_8785() -> Result<()> {
    let seq = doc("[\"x\",\"y\"]");
    let rows: [(&str, &str); 3] = [
        (
            "2",
            "- b:\n  - ? |2-\n       q\n      r\n    : - x\n      - y\n",
        ),
        (
            "3",
            "- b:\n - ? |3-\n       q\n      r\n   :  - x\n      - y\n",
        ),
        (
            "4",
            "- b:\n  - ? |4-\n         q\n        r\n    :   - x\n        - y\n",
        ),
    ];
    for (step, want) in rows {
        assert_eq!(
            yq(&seq, ".", &["-p", "json", "-I", step, "-c"])?,
            want,
            "-I {step} -c"
        );
    }
    Ok(())
}
