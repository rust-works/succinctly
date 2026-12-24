//! #8199: yq creates the path a computed left side reads through before it runs the right side:
//! `(.c | tag) = (.c | error(.))` over `b: 2` raises `null`, where succinctly exited 0 and left the
//! document. Every row is captured from yq v4.53.3, with and without `--eval-all`.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

const TWO_BS: &str = "b: 2\n---\nb: 3\n";
const TWO_CS: &str = "b: 2\nc: null\n---\nb: 3\nc: null\n";
const MODES: &[&[&str]] = &[&[], &["--eval-all"]];

fn check(input: &str, filter: &str, args: &[&str], expected: (&str, &str, i32)) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        expected,
        "{filter} {input:?} {args:?}"
    );
    Ok(())
}

#[test]
fn the_right_side_raises_on_the_created_node_8199() -> Result<()> {
    for (input, filter, message) in [
        (TWO_BS, "(.c | tag) = (.c | error(.))", "null"),
        (TWO_BS, "(.c | tag) += (.c | error(.))", "null"),
        (TWO_BS, "(.c | length) = (.c | error(.))", "null"),
        (TWO_BS, "(.c | tag) = (.c | tag | error(.))", "!!null"),
        (TWO_BS, "(.c | kind) = (.c | key | error(.))", "c"),
        (TWO_BS, "(.c | tag) = (.c | error(tag))", "!!null"),
        (TWO_BS, "(.c | tag) = (.c | error(.zz))", "aborted"),
        (TWO_BS, "(.c[1] | tag) = (.c | error(length))", "2"),
        ("b: 2\n---\nc: 1\n", "(.c | tag) = (.c | error(.))", "null"),
    ] {
        for args in MODES {
            let error = format!("Error: {message}");
            check(input, filter, args, ("", error.as_str(), 1))?;
        }
    }
    Ok(())
}

#[test]
fn a_right_side_that_answers_leaves_the_created_node_8199() -> Result<()> {
    for (input, filter, output) in [
        (TWO_BS, "(.c | tag) = 5", TWO_CS),
        (TWO_BS, "(.c | tag) = .c", TWO_CS),
        (TWO_BS, "(.c | length) = (.b | tag)", TWO_CS),
        ("b: 2\n", "(.c.d | tag) = 5", "b: 2\nc:\n  d: null\n"),
        (
            "b: 2\n",
            "(.c[1] | tag) = 5",
            "b: 2\nc:\n  - null\n  - null\n",
        ),
        // Nothing is created under a scalar, which has no target, so the right side is not read.
        (TWO_BS, "(.b.q | tag) = (.b | error(.))", TWO_BS),
        (TWO_BS, "(.b | tag) = 5", TWO_BS),
    ] {
        for args in MODES {
            check(input, filter, args, (output, "", 0))?;
        }
    }
    // The other nodes keep their comments and style.
    check(
        "# h\nb: 2 # x\nd: [1, 2]\n",
        "(.c | tag) = 5",
        &[],
        ("# h\nb: 2 # x\nd: [1, 2]\nc: null\n", "", 0),
    )
}

/// An operand, a binding and an `--eval-all` collect create nothing, in yq too.
#[test]
fn an_operand_a_binding_and_a_collect_create_nothing_8199() -> Result<()> {
    for (filter, args, output) in [
        ("((.c | tag) = 1) + {\"z\": 1}", MODES[0], "b: 2\nz: 1\n"),
        ("((.c | tag) = 1) as $x | $x", MODES[0], "b: 2\n"),
        ("[(.c | tag) = (.c | error(.))]", MODES[1], "- b: 2\n"),
    ] {
        check("b: 2\n", filter, args, (output, "", 0))?;
    }
    Ok(())
}

#[test]
fn in_place_writes_no_file_when_it_raises_8199() -> Result<()> {
    for args in [&["-i"][..], &["--eval-all", "-i"][..]] {
        for (filter, after, exit) in [
            ("(.c | tag) = (.c | error(.))", "b: 2\n", 1),
            ("(.c | tag) = 5", "b: 2\nc: null\n", 0),
        ] {
            let mut file = NamedTempFile::new()?;
            writeln!(file, "b: 2")?;
            let (_stdout, _stderr, code) = run_yq_files(filter, &[file.path()], args)?;
            assert_eq!(code, exit, "{filter} {args:?}");
            assert_eq!(std::fs::read_to_string(file.path())?, after, "{filter}");
        }
    }
    Ok(())
}

/// Beside another stage the path is not created (yq creates `c: null` in each): the creating write
/// lost the lines a later `select` reads and so emptied the second document, made a mapping of a
/// tagged `null`, and dropped the comments and style below the root.
#[test]
fn another_stage_keeps_the_nodes_it_had_8199() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    write!(file, "b: 1\n---\nl:\n  - 1\n  - 2\nb: 3\n")?;
    let filter = "(.c | tag) = 5 | del(.[] | select(line < 3))";
    let (_stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["--eval-all", "-i"])?;
    assert_eq!((stderr.as_str(), code), ("", 0));
    let kept = "{}\n---\nl:\n  - 1\n  - 2\nb: 3\n";
    assert_eq!(std::fs::read_to_string(file.path())?, kept);
    for (input, filter, output) in [
        (
            "b: 2\nc: null\n",
            ".c tag = \"!!str\" | (.c.d | tag) = 5",
            "b: 2\nc: \"null\"\n",
        ),
        (
            "a:\n  b: \"x\" # k\n  d: [1, 2]\n",
            ".a | (.c | tag) = 5",
            "b: \"x\" # k\nd: [1, 2]\n",
        ),
        ("b: 2\n", ".d = 1 | (.c | tag) = 5", "b: 2\nd: 1\n"),
    ] {
        check(input, filter, &[], (output, "", 0))?;
    }
    Ok(())
}

/// What still differs: yq raises for the first and the last and creates `c` for the others.
#[test]
fn what_keeps_the_old_route_8199() -> Result<()> {
    for filter in [
        "(.c | tag) = (.zz | error(.))",
        "(.c | tag) = (.b, .c)",
        "(.c | tag) += 5",
        "(.c | tag) |= 5",
        "(.c | line) = 5",
        "(.c | tag) = (.c | error(line))",
    ] {
        check("b: 2\n", filter, &[], ("b: 2\n", "", 0))?;
    }
    Ok(())
}
