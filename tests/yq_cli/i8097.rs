//! #8097: yq's `errorOperator` (v4.53.3) evaluates `error`'s message once over every node the
//! stage receives and raises its first answer, so a message that answers nothing at the first node
//! still raises what it answers at a later one (`.[] | error(select(. == 5))` over `a: 1` / `b: 5`
//! raises `5`, where a per-node evaluation raised `aborted` at `1`). Every row is captured from yq
//! v4.53.3, which writes `Error: <message>` to stderr and exits 1.

use anyhow::Result;

use crate::{run_jq_stdin_with_stderr, run_yq_stdin_with_stderr};

const AB: &str = "a: 1\nb: 5\n";

fn assert_raises(filter: &str, input: &str, args: &[&str], message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", format!("Error: {message}").as_str(), 1),
        "{filter} {args:?}"
    );
    Ok(())
}

#[test]
fn an_error_message_is_evaluated_over_the_whole_context_8097() -> Result<()> {
    for (filter, message) in [
        // The issue's table.
        (".. | error(key)", "a"),
        (".[] | error(select(. == 5))", "5"),
        (".[] | error(key | select(. == \"b\"))", "b"),
        // The first answer over the whole list, branch-major through a union in the message.
        (".[] | error(key, \"x\")", "a"),
        (".[] | error(. + 1, 9)", "2"),
        (".[] | error(select(. == 5) | . + 1)", "6"),
        (".[] | error(select(. == 5) | key)", "b"),
        (". as $d | .[] | error($d.b)", "5"),
        // The message is evaluated in full: an error in it raises, even after an answer.
        (
            ".[] | error(select(. == 1), (select(. == 5) | error(\"late\")))",
            "late",
        ),
        // Through a union, a parenthesis, a nested pipe, a collect and `with_dtf`, which hand the
        // stage the whole list.
        (".[] | (1, error(select(. == 5)))", "5"),
        (".[] | (error(select(. == 5)))", "5"),
        (".[] | (. | error(select(. == 5)))", "5"),
        (".[] | error(select(. == 5)) | 1", "5"),
        ("(.[] | error(select(. == 5))), 1", "5"),
        ("[.[] | error(select(. == 5))]", "5"),
        (".[] | (., 2) | error(select(. == 2))", "2"),
        (".[] | with_dtf(\"2006\"; error(select(. == 5)))", "5"),
        ("map(error(key | select(. == \"b\")))", "b"),
        (".. | select(true) | error(select(. == 5))", "5"),
    ] {
        assert_raises(filter, AB, &[], message)?;
    }
    Ok(())
}

/// Operators yq evaluates per node keep raising at the first node.
#[test]
fn an_error_inside_a_per_node_operator_is_unchanged_8097() -> Result<()> {
    for (filter, message) in [
        (".[] | error(.)", "1"),
        (".[] | [error(select(. == 5))]", "aborted"),
        (".[] | (error(select(. == 5)) // 3)", "aborted"),
        (".[] | 1 + error(select(. == 5))", "aborted"),
        (".[] | {\"k\": error(select(. == 5))}", "aborted"),
        (".[] | . as $x | error(select($x == 5))", "aborted"),
        (".[] | error(select(. == 5)) as $x | 1", "aborted"),
        ("with(.[]; error(.))", "1"),
        (".[] | error(\"lit\")", "lit"),
    ] {
        assert_raises(filter, AB, &[], message)?;
    }
    Ok(())
}

/// Without `--eval-all` each document is its own context; with it, the list is every document.
#[test]
fn an_error_message_over_several_documents_8097() -> Result<()> {
    let two = "a: 1\nb: 5\n---\nc: 3\nd: 7\n";
    assert_raises(".[] | error(select(. == 7))", two, &[], "aborted")?;
    assert_raises(".[] | error(select(. == 7))", two, &["ea"], "7")?;
    assert_raises(".[] | error(select(. > 4))", two, &[], "5")?;
    assert_raises(".[] | error(select(. > 4))", two, &["ea"], "5")?;
    let late = "b: 1\n---\na: 2\n";
    assert_raises("error(select(has(\"a\")) | .a)", late, &["ea"], "2")?;
    Ok(())
}

/// Rows yq answers otherwise that keep their old answer here, recorded in
/// `docs/compliance/yq/limitations.md`.
#[test]
fn recorded_error_rows_keep_their_answer_8097() -> Result<()> {
    // A write's right side stays per node (yq raises `5`).
    assert_raises(".c = (.[] | error(select(. == 5)))", AB, &[], "aborted")?;
    // An update raises at its first target (yq at its last, `5`), and `with(..; f)` starts at a
    // descendant (yq at the root, `aborted`) (#8136).
    assert_raises(".[] |= error(.)", AB, &[], "1")?;
    // A missing key in the message is `null` here and answers nothing in yq, which reads the
    // message's nodes without creating any (yq raises `aborted` for `error(.a)` over `b: 1`, and
    // `2` under `--eval-all` over `b: 1` / `a: 2`).
    assert_raises("error(.a)", "b: 1\n", &[], "null")?;
    assert_raises("error(.a)", "b: 1\n---\na: 2\n", &["ea"], "null")?;
    assert_raises("with(..; error(key))", AB, &[], "a")?;
    Ok(())
}

/// A message that reads its position after a stage that builds the nodes it stands on keeps the
/// per-node route, whose positions are the new value's, as yq's are.
#[test]
fn a_position_inside_a_built_value_is_unchanged_8097() -> Result<()> {
    assert_raises("[.[]] | .[] | error(key)", AB, &[], "0")?;
    assert_raises("[..] | .[] | error(key)", AB, &[], "0")?;
    assert_raises(
        "[.[]] | .[] | error(key | select(. == \"b\"))",
        AB,
        &[],
        "aborted",
    )?;
    // Under `--eval-all` a collect over the documents is one new value, whose members stand in it.
    assert_raises("[.a] | .[] | error(\"k\" + key)", AB, &["ea"], "k0")?;
    assert_raises("[.] | .[] | error(key, \"x\")", "[1, 5, 3]\n", &["ea"], "0")?;
    assert_raises(
        "[.. | select(tag == \"!!int\")] | .[] | error(key)",
        "a: 1\nb: 5\n---\nc: 3\nd: 7\n",
        &["ea"],
        "0",
    )?;
    // A message that reads no position is the whole list's there too.
    assert_raises("[.[]] | .[] | error(select(. == 5))", AB, &[], "5")?;
    Ok(())
}

/// jq evaluates the message per input, and an empty message backtracks (jq 1.7.1).
#[test]
fn jq_mode_is_unchanged_8097() -> Result<()> {
    let (stdout, _, code) = run_jq_stdin_with_stderr(
        "[.[] | try error(select(. == 5)) catch .]",
        "{\"a\":1,\"b\":5}",
        &["-c"],
    )?;
    assert_eq!((stdout.as_str(), code), ("[5]\n", 0));
    let (stdout, stderr, code) =
        run_jq_stdin_with_stderr(".[] | (1, error(select(. == 5)))", "{\"a\":1,\"b\":5}", &[])?;
    assert_eq!(stdout, "1\n1\n");
    assert!(stderr.contains("(not a string): 5"), "{stderr}");
    assert_eq!(code, 5);
    Ok(())
}
