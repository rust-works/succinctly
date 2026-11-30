//! #8244: a write behind a navigation that answers its nodes by iterating or selecting
//! (`.[] | .x = 1`, `..|select(tag == "!!seq") | .x? = 9`) printed each written node in block
//! style, where yq keeps the presentation the node has in the source (`[1]` stays `[1]`). The rest
//! of the pipe now runs on each node the navigation answers, as a static navigation's does
//! (#5286), so the node keeps its flow style, comments and quoting; a metadata write there is
//! applied instead of refused. Every row yq answers is captured from yq v4.53.3; the shapes left
//! on the old route pin this tool's earlier output.

use anyhow::Result;

use crate::{run_yq_file, run_yq_files, run_yq_stdin_with_stderr};

/// `(filter, input, flags, stdout)`: yq exits 0 with this output.
const KEPT: &[(&str, &str, &[&str], &str)] = &[
    // The issue's rows.
    (
        "..|select(tag==\"!!seq\")|.x? = 9",
        "r: [1]\n",
        &[],
        "[1]\n",
    ),
    (".r[] | .[\"0\"]?[] = 5", "r: [[1]]\n", &[], "[1]\n"),
    (
        ".r[] | .[\"0\"]?[] = 5",
        "r: [[1], {a: 2}]\n",
        &[],
        "[1]\n{a: 2, \"0\": []}\n",
    ),
    (
        ".[] | .x = 1",
        "- {a: 1}\n- 2\n- {b: [1]}\n",
        &[],
        "{a: 1, x: 1}\n2\n{b: [1], x: 1}\n",
    ),
    (
        ".[] | select(tag == \"!!map\") | .x |= 1",
        "a: {b: 1} # c\nd:\n  e: 2\n",
        &[],
        "{b: 1, x: 1} # c\ne: 2\nx: 1\n",
    ),
    (
        ".[] | .[0] += 1",
        "a: [1, 2]\nb: [3] # b\n",
        &[],
        "[2, 2]\n[4] # b\n",
    ),
    (
        ".[] | del(.[0])",
        "a: [1, 2]\nb: ['x', \"y\"]\n",
        &[],
        "[2]\n[\"y\"]\n",
    ),
    (
        ".a[] | sort_keys(.)",
        "a: [{z: 1, b: 2}]\n",
        &[],
        "{b: 2, z: 1}\n",
    ),
    (
        "(.a, .c) | .x = 1",
        "a: {b: 1}\nc: {d: [2]}\n",
        &[],
        "{b: 1, x: 1}\n{d: [2], x: 1}\n",
    ),
    (
        "first(.[]) | .x = 1",
        "a: {b: 1}\nc: {d: [2]}\n",
        &[],
        "{b: 1, x: 1}\n",
    ),
    // Each document on its own.
    (
        ".[] | .x = 1",
        "a: {b: 1}\n---\nc: {d: [2]}\n",
        &[],
        "{b: 1, x: 1}\n---\n{d: [2], x: 1}\n",
    ),
    // A metadata write was refused behind such a navigation (#2679).
    (
        ".[] | .x line_comment = \"n\"",
        "a: {b: 1}\nc: {d: 2}\n",
        &[],
        "{b: 1, x: null, # n\n}\n{d: 2, x: null, # n\n}\n",
    ),
    (
        ".[] | . style = \"flow\"",
        "a:\n  b: 1\nc: [2]\n",
        &[],
        "{b: 1}\n[2]\n",
    ),
    (
        ".. | select(tag==\"!!seq\") | .[0] tag = \"!!str\"",
        "a: [1]\n",
        &[],
        "[\"1\"]\n",
    ),
    // `.?` is the key `""` in yq, not the node itself.
    (
        ".[] | .? = 5",
        "a: {b: 1}\nc: [2]\n",
        &[],
        "{b: 1, \"\": 5}\n[2]\n",
    ),
    // `-o json` and `-P` print the values, as before.
    (
        ".[] | .x = 1",
        "a: {b: 1}\n",
        &["-o=json", "-I=0"],
        "{\"b\":1,\"x\":1}\n",
    ),
    (".[] | .x = 1", "a: {b: 1}\n", &["-P"], "b: 1\nx: 1\n"),
];

#[test]
fn a_write_behind_a_selecting_navigation_keeps_the_node_presentation_8244() -> Result<()> {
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
fn in_place_keeps_the_flow_style_8244() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.yml");
    std::fs::write(&path, "r: [1]\n")?;
    let (stdout, code) = run_yq_file(
        "..|select(tag==\"!!seq\")|.[0] = 9",
        path.to_str().unwrap(),
        &["-i"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&path)?, "[9]\n");
    Ok(())
}

/// A write that fails on one of the nodes fails the whole pipe, as in yq: nothing is printed and
/// the error is reported once.
#[test]
fn a_failing_write_prints_nothing_and_reports_once_8244() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".[] | .x = 9", "a: {b: 1}\nc: [2]\n", &[])?;
    assert_eq!(stdout, "");
    assert_eq!(stderr.matches("Error:").count(), 1, "{stderr}");
    assert_eq!(code, 1);
    // So does a navigation that raises.
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".[] | select(error(\"boom\")) | .x = 1", "a: {b: 1}\n", &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: boom", 1)
    );
    Ok(())
}

/// A `debug` in the navigation or in the write runs once per node it is asked of, as before: the
/// route is not taken, so nothing runs twice.
#[test]
fn an_effect_is_not_repeated_8244() -> Result<()> {
    for filter in [".[] | select(debug) | .x = 1", ".[] | .x = (1 | debug)"] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "a: {b: 1}\n", &["--jq-extensions"])?;
        assert_eq!((stdout.as_str(), code), ("b: 1\nx: 1\n", 0), "{filter}");
        assert_eq!(stderr.matches("DEBUG").count(), 1, "{filter}: {stderr}");
    }
    Ok(())
}

/// The shapes this route leaves alone keep their earlier output: a navigation that answers a
/// computed value (an absent key's `null`), the same node twice, or nodes inside one another (yq
/// writes them in place, so the outer one shows the inner writes), and a sequence item with a
/// comment after its `-`. So do a right side that reads the node it writes into (`.w = .`), and
/// every document of a run where one document is such a shape: a run never mixes the two routes,
/// so `-i` writes either yq's output or the earlier one. A restyle of a node with a core tag
/// (`!!seq`) stays refused, since yq
/// stops printing the tag it sets a style on.
#[test]
fn the_shapes_left_on_the_old_route_8244() -> Result<()> {
    let unchanged: &[(&str, &str, &str)] = &[
        ("(.a, .zz) | .x = 1", "a: {b: 1}\n", "b: 1\nx: 1\nx: 1\n"),
        (
            "first(.[]) | .w = .",
            "[{a: 1}, [1, 2], 3]\n",
            "a: 1\nw:\n  a: 1\n  w: null\n",
        ),
        (
            "..|select(tag==\"!!seq\") | .x? = 9",
            "a: [1]\n---\na: {b: 1}\n---\n- [1]\n- {c: 2}\n",
            "- 1\n---\n- - 1\n- c: 2\n- 1\n",
        ),
        (
            "(.a, .a) | .x |= 1",
            "a: {b: 1}\n",
            "b: 1\nx: 1\nb: 1\nx: 1\n",
        ),
        (
            "..|select(tag==\"!!map\") | .x = 1",
            "a: {b: {c: 1}}\n",
            "a:\n  b:\n    c: 1\n    x: 1\n  x: 1\nx: 1\nb:\n  c: 1\n  x: 1\nx: 1\nc: 1\nx: 1\n",
        ),
        (
            ".[] | .x = 1",
            "- # dash\n  a: [1]\n- {b: 2}\n",
            "a:\n  - 1\nx: 1\nb: 2\nx: 1\n",
        ),
    ];
    for &(filter, input, want) in unchanged {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter} over {input:?}"
        );
    }
    for (filter, input) in [
        (".[] | . style = \"flow\"", "s: !!seq [1, 2]\n"),
        (
            "..|select(tag==\"!!map\") | .x line_comment = \"c\"",
            "a: [1]\n---\na: {b: 1}\n---\n- [1]\n- {c: 2}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(stderr.contains("metadata assignment"), "{filter}: {stderr}");
    }
    Ok(())
}

/// Writes the node-by-node route does not answer as the whole document does keep that route's
/// answer: one that replaces the node itself (the new node does not keep the comment above the
/// old one, as in yq), and the refusals of a `tag` write after a value write, an `alias` write and
/// a `head_comment` write.
#[test]
fn writes_left_to_the_whole_document_route_8244() -> Result<()> {
    let input = "a:\n  # item\n  - {a: 1}\n  - {b: 2}\n";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".a[] | . = 5", input, &[])?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("5\n5\n", "", 0));
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("in.yml");
    std::fs::write(&path, input)?;
    let (stdout, code) = run_yq_file(".a[] | . = 5", path.to_str().unwrap(), &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(&path)?, "5\n5\n");
    for (filter, input, flags) in [
        (
            ".[] | .x = \"1\" | .x tag = \"!!int\"",
            "a: {b: 1}\n",
            &[][..],
        ),
        (
            ".[] | .b alias = \"foo\"",
            "a: {b: 1}\nc: {b: 2}\n",
            &[][..],
        ),
        (
            ".[] | . head_comment = \"h\"",
            "a: {b: 1}\n",
            &["--unwrapScalar=false"][..],
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}

/// A run over several files keeps the whole-document route for all of them.
#[test]
fn several_files_keep_the_whole_document_route_8244() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let first = dir.path().join("f0.yml");
    let second = dir.path().join("f1.yml");
    std::fs::write(&first, "a: {b: 1}\n")?;
    std::fs::write(&second, "c: {d: 2}\n")?;
    let (stdout, stderr, code) = run_yq_files(".[] | .x = 1", &[&first, &second], &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("b: 1\nx: 1\n---\nd: 2\nx: 1\n", "", 0)
    );
    Ok(())
}

/// `--doc N` (succinctly's own flag) evaluates one document, which takes the route as that
/// document alone does: yq prints `{d: [2], x: 1}` for `.[] | .x = 1` over `c: {d: [2]}`.
#[test]
fn one_document_of_several_takes_the_route_8244() -> Result<()> {
    let input = "a: {b: 1}\n---\nc: {d: [2]}\n";
    for (doc, want) in [("0", "{b: 1, x: 1}\n"), ("1", "{d: [2], x: 1}\n")] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(".[] | .x = 1", input, &["--doc", doc])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "--doc {doc}"
        );
    }
    Ok(())
}

/// succinctly's own surface (`--jq-extensions`, no yq oracle) keeps the whole-document route for
/// `setpath`/`delpaths` and for a write onto `(.)?`, the node itself: the output is main's.
#[test]
fn jq_extension_writes_keep_the_whole_document_route_8244() -> Result<()> {
    for (filter, input, want) in [
        (
            ".[] | setpath([\"x\"]; 1)",
            "a: {b: 1}\nc: {d: [2]}\n",
            "b: 1\nx: 1\nd:\n  - 2\nx: 1\n",
        ),
        (
            ".[] | delpaths([[\"b\"]])",
            "a: {b: 1}\nc: {d: [2]}\n",
            "{}\nd:\n  - 2\n",
        ),
        (".[] | (.)? = 5", "a: {b: 1}\nc: {d: 2}\n", "5\n5\n"),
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
