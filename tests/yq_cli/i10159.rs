//! #10159: an update computed from the node behind a navigation that answers several
//! (`.l[] | .a |= . + 1`) printed each node without its tags, comments, quotes and flow style, which
//! the node-by-node route of #8244 kept for a literal right side only. Every row of `KEPT` is
//! captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_file, run_yq_stdin_with_stderr};

const NUMBERS: &str = "l:\n  - a: 0x1F # c\n    b: !Ref \"q\"\n  - {a: 2, b: 'x'} # t\n";
const STRINGS: &str = "l:\n  - a: \" tRue \" # c\n    b: !T 'Cd' # d\n  - {a: 'NULL', b: l}\n";
const LOOKALIKES: &str =
    "l:\n  - a: TRUE\n    b: \"12\" # s\n  - {a: \"true\", b: 'null'}\n  - a: ~\n    b: \"\"\n";
const NESTED: &str = "l:\n  - a: [3, 'x'] # c\n    b: {k: 'v'} # d\n  - a:\n      - 1 # one\n    b:\n      k: 'v' # kk\n";

/// `(filter, input, flags, stdout)`: yq exits 0 with this output.
const KEPT: &[(&str, &str, &[&str], &str)] = &[
    (
        ".l[] | .a |= . + 1",
        NUMBERS,
        &[],
        "a: 0x20 # c\nb: !Ref \"q\"\n{a: 3, b: 'x'} # t\n",
    ),
    (
        ".l[] | .a |= (. - 1) * 2",
        NUMBERS,
        &[],
        "a: 0x3C # c\nb: !Ref \"q\"\n{a: 2, b: 'x'} # t\n",
    ),
    (
        ".l[] | .b |= . + \"x\"",
        NUMBERS,
        &[],
        "a: 0x1F # c\nb: !Ref \"qx\"\n{a: 2, b: 'xx'} # t\n",
    ),
    (
        ".l[] | .a |= tostring",
        NUMBERS,
        &[],
        "a: \"0x1F\" # c\nb: !Ref \"q\"\n{a: \"2\", b: 'x'} # t\n",
    ),
    (
        ".l[] | .b |= \"n-\\(.)\"",
        NUMBERS,
        &[],
        "a: 0x1F # c\nb: !Ref \"n-q\"\n{a: 2, b: 'n-x'} # t\n",
    ),
    (
        ".l[] | .b |= length",
        NUMBERS,
        &[],
        "a: 0x1F # c\nb: !Ref 1\n{a: 2, b: 1} # t\n",
    ),
    (
        ".l[] | .a |= .x",
        LOOKALIKES,
        &[],
        "a: TRUE\nb: \"12\" # s\n{a: \"true\", b: 'null'}\na: null\nb: \"\"\n",
    ),
    (
        ".l[] | .a = \"\\(.b)-\\(.a + 1)\"",
        NUMBERS,
        &[],
        "a: q-0x20 # c\nb: !Ref \"q\"\n{a: x-3, b: 'x'} # t\n",
    ),
    (
        ".l[] | .a = (.b | tostring)",
        NUMBERS,
        &[],
        "a: \"q\" # c\nb: !Ref \"q\"\n{a: x, b: 'x'} # t\n",
    ),
    (
        ".l[] | .a |= upcase",
        STRINGS,
        &[],
        "a: \" TRUE \" # c\nb: !T 'Cd' # d\n{a: 'NULL', b: l}\n",
    ),
    (
        ".l[] | .a[0] = \"\\(.b.k)\"",
        NESTED,
        &[],
        "a: [v, 'x'] # c\nb: {k: 'v'} # d\na:\n  - v # one\nb:\n  k: 'v' # kk\n",
    ),
    (
        ".l[] | .a = \"\\(.b)\"",
        "l:\n  - a: \"q\"\n    b: 2025-01-01 # d\n  - {a: 'q', b: 0b11}\n",
        &[],
        "a: \"2025-01-01\"\nb: 2025-01-01 # d\n{a: '0b11', b: 0b11}\n",
    ),
    (
        ".l[] | .a |= .k",
        "l:\n  - a: {k: 2025-01-01} # c\n    b: \"q\"\n  - {a: {k: 0b11}, b: 'x'}\n",
        &[],
        "a: 2025-01-01 # c\nb: \"q\"\n{a: 0b11, b: 'x'}\n",
    ),
    (
        ".l[] | .a |= (trim | downcase)",
        STRINGS,
        &[],
        "a: \"true\" # c\nb: !T 'Cd' # d\n{a: 'null', b: l}\n",
    ),
    (
        ".l[] | .a |= sub(\"N\"; \"n\")",
        STRINGS,
        &[],
        "a: \" tRue \" # c\nb: !T 'Cd' # d\n{a: 'nULL', b: l}\n",
    ),
    (
        ".l[] | .b |= (. | upcase)",
        STRINGS,
        &[],
        "a: \" tRue \" # c\nb: !T 'CD' # d\n{a: 'NULL', b: L}\n",
    ),
    (
        ".l[] | .a |= tostring",
        LOOKALIKES,
        &[],
        "a: \"TRUE\"\nb: \"12\" # s\n{a: \"true\", b: 'null'}\na: \"~\"\nb: \"\"\n",
    ),
    (
        ".l[] | .a = \"\\(.b)\"",
        LOOKALIKES,
        &[],
        "a: \"12\"\nb: \"12\" # s\n{a: \"null\", b: 'null'}\na: \"\"\nb: \"\"\n",
    ),
    (
        ".l[] | .b |= sub(\"2\", \"\")",
        LOOKALIKES,
        &[],
        "a: TRUE\nb: \"1\" # s\n{a: \"true\", b: 'null'}\na: ~\nb: \"\"\n",
    ),
    (
        ".l[] | .c = (.b | length)",
        LOOKALIKES,
        &[],
        "a: TRUE\nb: \"12\" # s\nc: 2\n{a: \"true\", b: 'null', c: 4}\na: ~\nb: \"\"\nc: 0\n",
    ),
    (
        ".l[] | .a[] |= . + \"s\"",
        NESTED,
        &[],
        "a: [3s, 'xs'] # c\nb: {k: 'v'} # d\na:\n  - 1s # one\nb:\n  k: 'v' # kk\n",
    ),
    (
        ".l[] | .a |= . + [7]",
        NESTED,
        &[],
        "a: [3, 'x', 7] # c\nb: {k: 'v'} # d\na:\n  - 1 # one\n  - 7\nb:\n  k: 'v' # kk\n",
    ),
    (
        ".l[] | .b |= tostring",
        NESTED,
        &[],
        "a: [3, 'x'] # c\nb: \"{k: 'v'} # d\" # d\na:\n  - 1 # one\nb: \"k: 'v' # kk\"\n",
    ),
    (
        ".l[] | (.a[] | select(. == 1)) |= . + 1",
        NESTED,
        &[],
        "a: [3, 'x'] # c\nb: {k: 'v'} # d\na:\n  - 2 # one\nb:\n  k: 'v' # kk\n",
    ),
    (
        ".l[] | select(.a == 2) | .b |= upcase",
        NUMBERS,
        &[],
        "{a: 2, b: 'X'} # t\n",
    ),
    (
        ".l[] | .a |= . + 1 | .b line_comment = \"n\"",
        NUMBERS,
        &[],
        "a: 0x20 # c\nb: !Ref \"q\" # n\n{a: 3, b: 'x', # n\n} # t\n",
    ),
    (
        ".[] | .a |= . + 1",
        "p: {a: 1}\n---\nq:\n  a: 2 # c\n",
        &[],
        "{a: 2}\n---\na: 3 # c\n",
    ),
    (
        ".l[] | .b |= upcase",
        "l: [{b: 'x'}, 3]\n",
        &[],
        "{b: 'X'}\n3\n",
    ),
    (
        ".l[] | .b |= upcase",
        NUMBERS,
        &["--unwrapScalar=false"],
        "a: 0x1F # c\nb: !Ref \"Q\"\n{a: 2, b: 'X'} # t\n",
    ),
    (
        ".l[] | .a |= . + 1",
        NUMBERS,
        &["-o=json", "-I=0"],
        "{\"a\":32,\"b\":\"q\"}\n{\"a\":3,\"b\":\"x\"}\n",
    ),
];

#[test]
fn a_computed_update_keeps_the_presentation_of_each_node_10159() -> Result<()> {
    for &(filter, input, flags, want) in KEPT {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {input:?} with {flags:?}"
        );
    }
    Ok(())
}

/// `-i` writes what stdout shows.
#[test]
fn in_place_keeps_the_presentation_10159() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.yml");
    std::fs::write(&path, NUMBERS)?;
    let (stdout, code) = run_yq_file(".l[] | .a |= . + 1", path.to_str().unwrap(), &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(
        std::fs::read_to_string(&path)?,
        "a: 0x20 # c\nb: !Ref \"q\"\n{a: 3, b: 'x'} # t\n"
    );
    Ok(())
}

/// An update that fails on one node prints nothing and reports once, as in yq, and with the error
/// of the whole-document route, which `-o json` takes.
#[test]
fn a_failing_update_reports_as_before_10159() -> Result<()> {
    for (filter, input) in [
        (".l[] | .b |= upcase", "l:\n  - b: 'x' # c\n  - b: 3\n"),
        (
            ".l[] | .a |= . + 1",
            "l:\n  - a: 1 # c\n  - a: [1]\n  - a: {b: 1}\n",
        ),
        (
            ".l[] | .b = .a + {\"z\": 1}",
            "l:\n  - {a: {y: 1}}\n  - {a: 1}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        let (_, whole, _) = run_yq_stdin_with_stderr(filter, input, &["-o=json"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert_eq!(stderr.matches("Error:").count(), 1, "{filter}: {stderr}");
        assert_eq!(stderr, whole, "{filter}");
    }
    Ok(())
}

/// What is not computed from the node alone, or would put a comment of it in another place, keeps
/// this tool's earlier output: an array or object around a read, a case change of another node, two
/// targets, the node's key, a `=` that copies or adds to another node (a plain date or `0b11` of it
/// stays plain, as in yq, and is not put in the quotes of the value it replaces), and a `=` that
/// reads the node it writes into.
#[test]
fn the_right_sides_left_on_the_old_route_10159() -> Result<()> {
    for (filter, input, want) in [
        (
            ".l[] | .a |= [.]",
            NUMBERS,
            "a:\n  - 0x1F\nb: q\na:\n  - 2\nb: x\n",
        ),
        (
            ".l[] | .c = {\"k\": .a}",
            NUMBERS,
            "a: 0x1F\nb: q\nc:\n  k: 0x1F\na: 2\nb: x\nc:\n  k: 2\n",
        ),
        (
            ".l[] | .a = (.b | upcase)",
            NUMBERS,
            "a: Q\nb: q\na: X\nb: x\n",
        ),
        (
            ".l[] | (.a, .b) |= tostring",
            NUMBERS,
            "a: \"0x1F\"\nb: \"q\"\na: \"2\"\nb: x\n",
        ),
        (".l[] | .a = key", NUMBERS, "a: 0\nb: q\na: 1\nb: x\n"),
        (
            ".l[] | .a = .b",
            "l:\n  - a: \"q\"\n    b: 2025-01-01 # d\n  - {a: 'q', b: 0b11}\n",
            "a: 2025-01-01\nb: 2025-01-01\na: 0b11\nb: 0b11\n",
        ),
        (
            ".l[] | .a = (.b)",
            "l:\n  - a: \"q\"\n    b: 2025-01-01 # d\n  - {a: 'q', b: 0b11}\n",
            "a: 2025-01-01\nb: 2025-01-01\na: 0b11\nb: 0b11\n",
        ),
        (
            ".l[] | .a = null + .b",
            "l:\n  - a: \"q\"\n    b: 2025-01-01 # d\n  - {a: 'q', b: 0b11}\n",
            "a: 2025-01-01\nb: 2025-01-01\na: 0b11\nb: 0b11\n",
        ),
        (
            ".l[] | .c.w = (.c | length)",
            "l: [{c: {k: 'v'}}]\n",
            "c:\n  k: v\n  w: 2\n",
        ),
        (
            ".l[] | .c.w = .c",
            "l: [{c: {k: 'v'}}]\n",
            "c:\n  k: v\n  w:\n    k: v\n    w: null\n",
        ),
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
