//! #9086: yq reads `setpath`'s path once over every node that reaches it, so after a `.[]` a path
//! that each node answers is several paths: `.l[] | setpath(["q"]; 1)` over two elements is
//! refused, where each element was written. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "l:\n  - {k: a, v: 1}\n  - {k: b, v: 2}\ns: [{}]\ne: []\n";

fn run(filter: &str, args: &[&str]) -> Result<(String, String, i32)> {
    let mut all = vec!["-o=json", "-I=0"];
    all.extend_from_slice(args);
    run_yq_stdin_with_stderr(filter, DOC, &all)
}

fn assert_refused(filter: &str, error: &str) -> Result<()> {
    let (stdout, stderr, status) = run(filter, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim(), status),
        ("", format!("Error: SETPATH: {error}").as_str(), 1),
        "{filter}"
    );
    Ok(())
}

#[test]
fn several_nodes_are_several_paths_9086() -> Result<()> {
    for filter in [
        ".l[] | setpath([\"q\"]; 1)",
        ".l[] | setpath([\"q\"]; .v)",
        ".l[] | setpath([.k]; 1)",
        ".l | .[] | setpath([]; 9)",
        "(.l[0], .l[1]) | setpath([\"q\"]; .v)",
        "[.l[] | setpath([\"q\"]; .v)]",
        "{\"k\": (.l[] | setpath([\"q\"]; .v))}",
        "(.l[] | setpath([\"q\"]; .v)) // 3",
        ".s[] as $x | .l[] | setpath([\"q\"]; 1)",
        ".l[] | setpath([\"q\"]; 1) | .q = 2",
        // The path is counted before any value is read.
        ".l[] | setpath([\"q\"]; error(\"x\"))",
    ] {
        assert_refused(filter, "expected single path but found 2 results instead")?;
    }
    // `--jq-extensions` adds builtins and leaves yq's own as they are.
    let filter = ".l[] | setpath([\"q\"]; 1)";
    let (stdout, stderr, status) = run(filter, &["--jq-extensions"])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim(), status),
        (
            "",
            "Error: SETPATH: expected single path but found 2 results instead",
            1
        ),
        "--jq-extensions {filter}"
    );
    Ok(())
}

/// The path is read over an empty list too: a literal path answers once and writes nothing, and a
/// path that reads a node finds none.
#[test]
fn an_empty_list_reads_the_path_9086() -> Result<()> {
    for filter in [
        ".e[] | setpath(.p; 1)",
        ".l[] | select(false) | setpath(.p; 1)",
    ] {
        assert_refused(filter, "expected single path but found 0 results instead")?;
    }
    assert_refused(
        ".e[] | setpath(\"q\"; 1)",
        "expected path array, but got !!str instead",
    )?;
    let filter = ".e[] | setpath([\"q\"]; 1)";
    let (stdout, stderr, status) = run(filter, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), status),
        ("", "", 0),
        "{filter}"
    );
    Ok(())
}

/// One node is written as before, and `|=` gives each node its own `setpath`.
#[test]
fn one_node_is_written_9086() -> Result<()> {
    for (filter, expected) in [
        (
            ".l[] | select(.v == 1) | setpath([\"q\"]; .k)",
            "{\"k\":\"a\",\"v\":1,\"q\":\"a\"}\n",
        ),
        (".s[] | setpath([\"q\"]; 1)", "{\"q\":1}\n"),
        (".s[] | setpath([\"q\"]; 1) | .q", "1\n"),
        (
            ".l[] |= setpath([\"q\"]; .v)",
            "{\"l\":[{\"k\":\"a\",\"v\":1,\"q\":1},{\"k\":\"b\",\"v\":2,\"q\":2}],\"s\":[{}],\"e\":[]}\n",
        ),
    ] {
        let (stdout, stderr, status) = run(filter, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The count only refuses: a node that is written keeps its position for the stages after it,
/// also when it was reached through a `.[]`.
#[test]
fn one_node_after_a_fan_out_keeps_its_position_9086() -> Result<()> {
    let doc = "a: [{x: 1}]\nb: 2\n";
    for (filter, expected) in [
        (".a[] | setpath([\"q\"]; 1) | key", "0\n"),
        (".a[] | setpath([\"q\"]; 1) | path", "[\"a\",0]\n"),
        ("[.a[] | setpath([\"q\"]; 1) | key]", "[0]\n"),
        (
            ".a[] | setpath([\"q\"]; 1) | select(key == 0)",
            "{\"x\":1,\"q\":1}\n",
        ),
    ] {
        let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// The list is counted once, over the whole document's pipe: an element with no node of its own is
/// no refusal, and a bound path is one path however many nodes reach it.
#[test]
fn the_whole_list_is_counted_once_9086() -> Result<()> {
    for (doc, filter, expected) in [
        (
            "a:\n  - b:\n      - {p: [q]}\n  - b: []\n",
            ".a[] | .b[] | setpath(.p; 1)",
            "{\"p\":[\"q\"],\"q\":1}\n",
        ),
        (
            "m: [[{}], []]\n",
            ".m[] | .[] | setpath(.x // [\"q\"]; 1)",
            "{\"q\":1}\n",
        ),
        (
            "pp: [r]\nm: [{v: 1}, {v: 2}]\nan: &an 1\nb: *an\n",
            ".pp as $p | .m[] | setpath($p; 1)",
            "{\"v\":1,\"r\":1}\n{\"v\":2,\"r\":1}\n",
        ),
        (
            "m: [{v: 1}, {v: 2}]\nan: &an 1\nb: *an\n",
            "[\"r\"] as $p | .m[] | setpath($p; 1)",
            "{\"v\":1,\"r\":1}\n{\"v\":2,\"r\":1}\n",
        ),
    ] {
        let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), status),
            (expected, "", 0),
            "{filter}"
        );
    }
    // Sixteen `setpath` stages after a fan-out took seconds when each asked for the ones before.
    let stages: Vec<String> = (0..16)
        .map(|i| format!("setpath([\"k{i}\"]; {i})"))
        .collect();
    let filter = format!(".s[] | {} | .k15", stages.join(" | "));
    let start = std::time::Instant::now();
    let (stdout, stderr, status) = run(&filter, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), status),
        ("15\n", "", 0),
        "{filter}"
    );
    assert!(start.elapsed().as_secs() < 30, "{filter}");
    Ok(())
}

/// A position read after `setpath` does not stop the count, also below a key that may be absent.
#[test]
fn a_position_read_after_setpath_is_still_refused_9086() -> Result<()> {
    let doc = "a:\n  - {x: {}}\n  - {x: {}}\n";
    for filter in [
        ".a[] | .x | setpath([\"q\"]; 1) | key",
        ".a[] | .x | setpath([\"q\"]; 1) | .y = key",
    ] {
        let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim(), status),
            (
                "",
                "Error: SETPATH: expected single path but found 2 results instead",
                1
            ),
            "{filter}"
        );
    }
    Ok(())
}

/// Documents are one list under `ea` only.
#[test]
fn documents_are_counted_under_eval_all_only_9086() -> Result<()> {
    let docs = "l: [{}]\n---\nl: [{}]\n";
    let filter = ".l[] | setpath([\"q\"]; 1)";
    let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, docs, &["-o=json", "-I=0"])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), status),
        ("{\"q\":1}\n{\"q\":1}\n", "", 0)
    );
    let (stdout, stderr, status) =
        run_yq_stdin_with_stderr(filter, docs, &["-o=json", "-I=0", "--eval-all"])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim(), status),
        (
            "",
            "Error: SETPATH: expected single path but found 2 results instead",
            1
        )
    );
    Ok(())
}
