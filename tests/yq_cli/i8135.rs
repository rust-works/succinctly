//! #8135: yq never evaluates a write's right side when the target selects no node the write
//! would change: a `.x?` over a sequence, a name that spells an integer and indexes a sequence
//! onto a scalar, an index of a mapping (the key it spells) that only creates an empty
//! container. succinctly evaluated the right side there, so `error(...)` raised where yq leaves
//! the document as it is. Every row is captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_file, run_yq_stdin_with_stderr};

/// `(filter, input, flags, stdout)`: yq exits 0 with this output, the right side never read.
const UNREAD: &[(&str, &str, &[&str], &str)] = &[
    // `.x?` over a sequence matches nothing, at the end of the path or before more steps.
    (".r.x? = error(\"m\")", "r: [1]\n", &[], "r: [1]\n"),
    (
        ".r.x? += error(\"m\")",
        "r: [{x: 1}, 2]\n",
        &[],
        "r: [{x: 1}, 2]\n",
    ),
    (".r.x?.y = error(\"m\")", "r: [1]\n", &[], "r: [1]\n"),
    (".r.x?[0] = error(\"m\")", "r: [1]\n", &[], "r: [1]\n"),
    (
        ".r.x? = (.b | error(key))",
        "r: [1]\nb: 2\n",
        &[],
        "r: [1]\nb: 2\n",
    ),
    // A name that spells an integer indexes the sequence, here onto a scalar.
    (".r[\"0\"]?[] = error(\"m\")", "r: [1]\n", &[], "r: [1]\n"),
    (
        ".r[\"0\"].x = error(\"m\")",
        "r: [1]\n",
        &["-o=json", "-I=0"],
        "{\"r\":[1]}\n",
    ),
    // An index of a mapping is the key it spells: absent, it only creates an empty sequence.
    (
        ".r[2][] = error(\"m\")",
        "r: {a: 1}\n",
        &["-o=json", "-I=0"],
        "{\"r\":{\"a\":1,\"2\":[]}}\n",
    ),
    (
        ".r[2][] = (.b | error(key))",
        "r: {a: 1}\nb: 2\n",
        &[],
        "r: {a: 1, 2: []}\nb: 2\n",
    ),
    (
        ".r[2].x = error(\"m\")",
        "r: {\"2\": 5}\n",
        &[],
        "r: {\"2\": 5}\n",
    ),
    (
        ".r[3][]? = error(\"m\")",
        "r: []\n",
        &["-o=json", "-I=0"],
        "{\"r\":[null,null,null,[]]}\n",
    ),
    // A right side read at its position (`key`): the second document only creates `r: []`.
    (
        ".r[] = (.b | error(key))",
        "r: 5\n---\nb: 2\n",
        &[],
        "r: 5\n---\nb: 2\nr: []\n",
    ),
    (
        ".r[] += (.b | error(key))",
        "r: 5\n---\nb: 2\n",
        &[],
        "r: 5\n---\nb: 2\nr: []\n",
    ),
    (".r.x? |= error(\"m\")", "r: [1]\n", &[], "r: [1]\n"),
];

#[test]
fn a_write_whose_target_matches_nothing_never_reads_its_right_side_8135() -> Result<()> {
    for (filter, input, flags, want) in UNREAD {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*want, "", 0),
            "{filter} over {input:?}"
        );
    }
    Ok(())
}

/// The jq-extension `//=` follows `=`: no target, no right side.
#[test]
fn an_alternative_assignment_with_no_target_never_reads_its_right_side_8135() -> Result<()> {
    for (filter, input, want) in [
        (".r.x? //= error(\"m\")", "r: [1]\n", "r: [1]\n"),
        (
            ".r[] //= (.b | error(key))",
            "r: 5\n---\nb: 2\n",
            "r: 5\n---\nb: 2\nr: []\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &["--jq-extensions"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// `-i` writes the unchanged document back.
#[test]
fn an_in_place_write_with_no_target_keeps_the_file_8135() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.yml");
    std::fs::write(&path, "r: [1] # c\n")?;
    let (stdout, code) = run_yq_file(".r.x? = error(\"m\")", path.to_str().unwrap(), &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&path)?, "r: [1] # c\n");
    Ok(())
}

/// Writes that still read the right side: a name that spells an integer indexes the sequence,
/// past its end too (yq pads), and a name that is no integer, without `?`, is the left side's
/// error, as in yq.
#[test]
fn a_write_with_a_target_still_reads_its_right_side_8135() -> Result<()> {
    for (filter, input, want) in [
        (".r[\"0\"]? = 9", "r: [1]\n", "r: [9]\n"),
        (".r[\"1\"]? = 9", "r: [1, 2]\n", "r: [1, 9]\n"),
        (
            ".r[\"5\"]? = 9",
            "r: [1]\n",
            "r: [1, null, null, null, null, 9]\n",
        ),
        (".r[\"-1\"]? += 9", "r: [1]\n", "r: [10]\n"),
        (".r[\"0\"].x = 9", "r: [{a: 1}]\n", "r: [{a: 1, x: 9}]\n"),
        (".r[2][] = 9", "r: {a: 1}\n", "r: {a: 1, 2: []}\n"),
        // Through an alias the write keeps its right side, and the alias.
        (
            ".r[0][] = 9",
            "a: &x {k: 1}\nr: *x\n",
            "a: &x {k: 1, 0: []}\nr: *x\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {input:?}"
        );
    }
    for (filter, input, want) in [
        (".r[\"5\"]? = error(\"m\")", "r: [1]\n", "Error: m"),
        (".r[\"0\"]?.x = error(\"m\")", "r: [{a: 1}]\n", "Error: m"),
        (".r[2] = error(\"m\")", "r: {a: 1}\n", "Error: m"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", want, 1),
            "{filter} over {input:?}"
        );
    }
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".r.x = error(\"m\")", "r: [1]\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    assert!(stderr.contains("Cannot index array"), "{stderr}");
    Ok(())
}

/// `succinctly jq` evaluates the right side first, as jq 1.7.1 does.
#[test]
fn jq_still_evaluates_the_right_side_8135() -> Result<()> {
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr(".r.x? = error(\"m\")", "{\"r\":[1]}", &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("", 5));
    assert!(stderr.contains('m'), "{stderr}");
    Ok(())
}
