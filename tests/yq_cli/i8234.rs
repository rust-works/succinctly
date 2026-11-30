//! #8234: a write whose right side yq never reads (the skip route: only empty containers are
//! created, `.r["0"][] = error("m")`) printed a key its path spells as a string bare, so a key that
//! reads as another type (`"0"`, `"-1"`, `"true"`) came back as an integer, bool or null key
//! (`0: []` where yq writes `"0": []`). The write now keeps the presentation the same write with
//! a `null` right side keeps, which `--eval-all` follows too (per document, where no document
//! reads the right side). Every row is captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_file, run_yq_stdin_with_stderr};

/// `(filter, input, flags, stdout)`: yq exits 0 with this output, the right side never read.
const QUOTED: &[(&str, &str, &[&str], &str)] = &[
    (
        ".r[\"0\"][] = error(\"m\")",
        "b: 2\n",
        &[],
        "b: 2\nr:\n  \"0\": []\n",
    ),
    (
        ".r[\"0\"][] = (.b | error(key))",
        "b: 2\n",
        &[],
        "b: 2\nr:\n  \"0\": []\n",
    ),
    (
        ".r[\"-1\"][] = error(\"m\")",
        "r: {a: 1}\n",
        &[],
        "r: {a: 1, \"-1\": []}\n",
    ),
    (
        ".r[\"true\"]?[] += error(\"m\")",
        "r:\n  a: 1\n",
        &[],
        "r:\n  a: 1\n  \"true\": []\n",
    ),
    (
        ".r[\"1.5\"].x[] |= error(\"m\")",
        "r: {a: 1} # c\n",
        &[],
        "r: {a: 1, \"1.5\": {x: []}} # c\n",
    ),
    (
        ".r[\"0\"][] *= .b",
        "r: {a: 1}\n",
        &[],
        "r: {a: 1, \"0\": []}\n",
    ),
    (
        ".[\"0\"]?[] = error(\"m\")",
        "r: [ {}, [], 1 ]\n",
        &[],
        "r: [{}, [], 1]\n\"0\": []\n",
    ),
    // Each document on its own.
    (
        ".r[\"null\"][] = error(\"m\")",
        "r: {a: 1}\n---\nb: 2\n",
        &[],
        "r: {a: 1, \"null\": []}\n---\nb: 2\nr:\n  \"null\": []\n",
    ),
    // `--eval-all` answers each document on its own where none reads the right side, with its
    // flow style.
    (
        ".r[\"0\"][] = error(\"m\")",
        "r: {a: 1}\n---\nb: 2\n",
        &["ea"],
        "r: {a: 1, \"0\": []}\n---\nb: 2\nr:\n  \"0\": []\n",
    ),
    (
        ".r[\"true\"][] |= (.b | error(key))",
        "r: {a: 1}\n---\nb: 2\n",
        &["ea"],
        "r: {a: 1, \"true\": []}\n---\nb: 2\nr:\n  \"true\": []\n",
    ),
    (
        ".r[\"0\"][] = error(\"m\")",
        "r: {a: 1}\n---\nr: [1]\n",
        &["ea"],
        "r: {a: 1, \"0\": []}\n---\nr: [1]\n",
    ),
];

#[test]
fn a_skipped_write_keeps_a_string_key_quoted_8234() -> Result<()> {
    for (filter, input, flags, want) in QUOTED {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter} over {input:?} {flags:?}"
        );
    }
    Ok(())
}

/// Keys yq writes bare stay bare: an integer index makes an integer key, a key the mapping already
/// holds keeps its own spelling, and a plain string needs no quotes.
#[test]
fn a_skipped_write_leaves_a_bare_key_bare_8234() -> Result<()> {
    for (filter, input, want) in [
        (
            ".r[0][] = error(\"m\")",
            "r: {a: 1}\n",
            "r: {a: 1, 0: []}\n",
        ),
        (".r[\"0\"][] = error(\"m\")", "r: {0: []}\n", "r: {0: []}\n"),
        (
            ".r[\"0\"][] = error(\"m\")",
            "r: {\"0\": 5}\n",
            "r: {\"0\": 5}\n",
        ),
        (".r[\"a\"][] = error(\"m\")", "r: {a: 1}\n", "r: {a: 1}\n"),
        (".r.x? = error(\"m\")", "r: [1] # c\n", "r: [1] # c\n"),
        // A write that reads its right side is the ordinary write.
        (".r[] = .b", "r: [1]\nb: 2\n", "r: [2]\nb: 2\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// `-o=json` was already right (a JSON key is a string), and `-i` writes what stdout shows.
#[test]
fn a_skipped_write_in_json_and_in_place_8234() -> Result<()> {
    let (stdout, _, code) = run_yq_stdin_with_stderr(
        ".r[\"0\"][] = error(\"m\")",
        "r: {a: 1}\n",
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("{\"r\":{\"a\":1,\"0\":[]}}\n", 0));
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.yml");
    std::fs::write(&path, "r: {a: 1} # c\n")?;
    let (stdout, code) = run_yq_file(
        ".r[\"0\"][] = error(\"m\")",
        path.to_str().unwrap(),
        &["-i"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(
        std::fs::read_to_string(&path)?,
        "r: {a: 1, \"0\": []} # c\n"
    );
    Ok(())
}

/// The jq-extension `//=` follows `=`.
#[test]
fn an_alternative_assignment_that_skips_its_right_side_quotes_too_8234() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".r[\"007\"][] //= error(\"m\")",
        "r: {a: 1}\n",
        &["--jq-extensions"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("r: {a: 1, \"007\": []}\n", "", 0)
    );
    Ok(())
}

/// `--eval-all` keeps the list route where a document reads the right side: it raises, as in yq.
#[test]
fn eval_all_keeps_the_list_route_where_a_document_reads_the_right_side_8234() -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        ".r.b[] = error(\"m\")",
        "r: {a: 1}\n---\nr: {b: [1]}\n",
        &["ea"],
    )?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: m", 1)
    );
    Ok(())
}

/// A write that is not the whole filter is not asked about its right side: its nodes keep their
/// presentation as before (`x` needs no quotes).
#[test]
fn a_write_in_a_pipe_is_unchanged_8234() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".r.x[] = .b | .z = 1", "r: {a: 1}\n", &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("r: {a: 1, x: []}\nz: 1\n", "", 0)
    );
    Ok(())
}
