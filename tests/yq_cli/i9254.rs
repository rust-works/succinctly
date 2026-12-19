//! #9254: a mapping that spells one key text twice (`"1": a` and `1: b`, two keys to a YAML
//! reader) kept one record per text for how a key was written, so any write moved the quotes to
//! the other entry and their values traded places. Every row was captured from yq v4.53.3 unless
//! it says otherwise.

use std::process::{Command, Stdio};

use anyhow::Result;

/// `succinctly yq args... f0` over `document`: stdout, and what the file holds afterwards.
fn over(args: &[&str], document: &str) -> Result<(String, String)> {
    let dir = tempfile::tempdir()?;
    std::fs::write(dir.path().join("f0"), document)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .arg("yq")
        .args(args)
        .arg("f0")
        .current_dir(dir.path())
        .stdin(Stdio::null())
        .output()?;
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok((
        String::from_utf8(output.stdout)?,
        std::fs::read_to_string(dir.path().join("f0"))?,
    ))
}

/// Each document ends in `c: 5`, which the write changes; every other line comes back as it was.
#[test]
fn a_write_leaves_each_repeated_key_as_written_9254() -> Result<()> {
    for head in [
        "\"1\": a\n1: b\n",
        "1: b\n\"1\": a\n",
        "'1': a\n1: b\n",
        "!!str 1: a\n1: b\n",
        "\"true\": a\ntrue: b\n",
        "\"null\": a\nnull: b\n",
        "\"1.5\": a\n1.5: b\n",
        "\"x\": a\nx: b\n",
        "\"1\": a\n1: b\n\"1\": d\n",
        "1: b\n\"1\": a\n1: d\n",
        "\"1\": a # one\n1: b # two\n",
        "\"1\": # one\n  x: 1\n1: # two\n  y: 2\n",
        "!Foo a: 1\na: 2\n",
        "# h1\n\"1\": a\n# h2\n1: b\n",
        "\"1\": \"q\"\n1: 's'\n",
        "k:\n  \"1\": a\n  1: b\n",
        "- \"1\": a\n  1: b\n",
    ] {
        let (filter, document, expected) = if head.starts_with('-') {
            (
                ".[1].c = 6",
                format!("{head}- c: 5\n"),
                format!("{head}- c: 6\n"),
            )
        } else {
            (".c = 6", format!("{head}c: 5\n"), format!("{head}c: 6\n"))
        };
        assert_eq!(over(&[filter], &document)?.0, expected, "{document:?}");
        assert_eq!(
            over(&["-i", filter], &document)?.1,
            expected,
            "-i {document:?}"
        );
    }
    assert_eq!(
        over(&[".c = 6"], "{\"a\": 1, \"a\": 2, c: 5}\n")?.0,
        "{\"a\": 1, \"a\": 2, c: 6}\n"
    );
    Ok(())
}

#[test]
fn a_copy_leaves_each_repeated_key_as_written_9254() -> Result<()> {
    const PAIR: &str = "\"1\": a\n1: b\nc: 5\n";
    for (filter, document, expected) in [
        (". as $x | $x", PAIR, PAIR),
        ("to_entries | from_entries", PAIR, PAIR),
        (
            "to_entries | from_entries",
            "1: b\n\"1\": a\nc: 5\n",
            "1: b\n\"1\": a\nc: 5\n",
        ),
        ("keys", PAIR, "- \"1\"\n- 1\n- c\n"),
        (
            "to_entries",
            PAIR,
            "- key: \"1\"\n  value: a\n- key: 1\n  value: b\n- key: c\n  value: 5\n",
        ),
        (
            "to_entries | .[0]",
            "&k a: 1\na: 2\nc: *k\n",
            "key: &k a\nvalue: 1\n",
        ),
    ] {
        assert_eq!(
            over(&[filter], document)?.0,
            expected,
            "{filter} {document:?}"
        );
    }
    Ok(())
}

/// An earlier key's anchor is not printed where the name is declared elsewhere: an alias behind
/// that key would read as the key. The mapping prints as this build always has under `sort_keys`;
/// yq writes the last entry over the earlier ones.
#[test]
fn an_earlier_keys_anchor_never_captures_an_alias_9254() -> Result<()> {
    const DOCUMENT: &str = "m: &q 5\nz: *q\n&q \"n\": a\nn: b\n";
    let expected = "m: &q 5\n\"n\": a\nn: b\nz: *q\n";
    assert_eq!(over(&["sort_keys(.)"], DOCUMENT)?.0, expected);
    assert_eq!(over(&["-i", "sort_keys(.)"], DOCUMENT)?.1, expected);
    assert_eq!(
        over(
            &["{\"a\": .m, \"b\": ., \"c\": .z}"],
            "m: &q 5\nz: *q\n&q \"n\": a\nn: b\n"
        )?
        .0,
        "a: &q 5\nb:\n  m: &q 5\n  z: *q\n  \"n\": a\n  n: b\nc: *q\n"
    );
    Ok(())
}

/// An anchor on a key spelled unlike its later twin stays on its own key. yq keeps the `*q` below
/// it; here the alias is written out, as a shadow entry's anchor is not one an alias can name
/// (recorded in docs/compliance/yq/limitations.md).
#[test]
fn an_anchor_stays_with_the_key_that_declares_it_9254() -> Result<()> {
    assert_eq!(
        over(&[".d = 1"], "&q \"1\": a\n1: b\nc: *q\n")?.0,
        "&q \"1\": a\n1: b\nc: \"1\"\nd: 1\n"
    );
    Ok(())
}
