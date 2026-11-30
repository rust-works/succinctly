//! #8141: a metadata write's right side, evaluated by the pass that resolves the writes.
//! - `tag` of an integer read `!!float` there (the value is reindexed with each integer spelled as
//!   the bridge's computed-integer token), so `.[] line_comment |= (select(tag == "!!int") |
//!   error(.))` raised `aborted` where yq raises `1`, and `.[] tag |= tag` wrote `!!float 1`.
//!   It reads `!!int` now for a value target of `line_comment`, `style`, `tag`, `anchor` or
//!   `alias` in a document without an alias, an explicit tag or a merge key (for a `|=`, when no
//!   target is a string), and as before elsewhere.
//! - An `=` whose target names no node (`.r.x` over `r: 5`, `.zz[]`, `select(false)`) evaluated
//!   nothing, where yq evaluates the right side once and raises its error, or `unknown style`;
//!   only a right side that reads no input and has no effect is evaluated so.
//! - A `|=` target the right side gives no node keeps the text the target before it set, `""`
//!   before the first, as in yq, where it was cleared; only for value targets, the `line_comment`,
//!   `style`, `tag`, `anchor` and `alias` slots, a right side that reads the target's value alone
//!   (and its `tag` only over targets that are no string), and a document without an alias, an
//!   explicit tag or a merge key.
//!
//! Every row is captured from yq v4.53.3 (which writes `Error: <message>` to stderr and exits 1),
//! except those marked as left as they were, which record what succinctly still does.

use anyhow::Result;
use std::io::Write;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin_with_stderr};

fn file(text: &str) -> Result<NamedTempFile> {
    let mut file = NamedTempFile::new()?;
    file.write_all(text.as_bytes())?;
    Ok(file)
}

fn assert_raises(filter: &str, input: &str, message: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", format!("Error: {message}").as_str(), 1),
        "{filter}"
    );
    Ok(())
}

fn assert_prints(filter: &str, input: &str, expected: &str) -> Result<()> {
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, input, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        (expected, "", 0),
        "{filter}"
    );
    Ok(())
}

#[test]
fn the_issue_rows_8141() -> Result<()> {
    assert_raises(
        ".[] line_comment |= (select(tag == \"!!int\") | error(.))",
        "a: 1\nb: 5\n",
        "1",
    )?;
    assert_prints(
        ".a head_comment |= (select(false) | \"a\\(.)\")",
        "a: 1\n",
        "a: 1\n# a\n",
    )
}

#[test]
fn a_metadata_right_side_reads_an_integer_tag_as_int_8141() -> Result<()> {
    let numbers = "a: 1\nb: 0x10\nc: 2.5\nj: -7\n";
    assert_prints(
        ".[] line_comment |= tag",
        numbers,
        "a: 1 # !!int\nb: 0x10 # !!int\nc: 2.5 # !!float\nj: -7 # !!int\n",
    )?;
    assert_prints(".[] tag |= tag", numbers, numbers)?;
    assert_prints(".a line_comment = (.a | tag)", "a: 1\n", "a: 1 # !!int\n")?;
    assert_prints(
        ".[] line_comment |= ([.] | .[0] | tag)",
        "- 1\n- -2\n- 3.0\n",
        "- 1 # !!int\n- -2 # !!int\n- 3.0 # !!float\n",
    )?;
    // jq's `type` is untouched.
    let (stdout, code) = run_jq_stdin("[.[] | type]", "[1, 2.5]", &["-c"])?;
    assert_eq!((stdout.as_str(), code), ("[\"number\",\"number\"]\n", 0));
    Ok(())
}

const NO_TARGET: &str = "r: 5\na: [1]\n";

#[test]
fn an_assignment_without_a_target_raises_its_right_side_8141() -> Result<()> {
    for (filter, message) in [
        (".r.x line_comment = error(\"q\")", "q"),
        (".zz[] line_comment = error(\"q\")", "q"),
        ("select(false) line_comment = error(\"q\")", "q"),
        (".r[] style = error(\"q\")", "q"),
        (".r.x head_comment = (\"y\", error(\"q\"))", "q"),
        (".r.x tag = error(\"x\" + \"y\")", "xy"),
        (
            ".r.x anchor = (\"a\" | test(\"(\"))",
            "error parsing regexp: missing closing ): `(`",
        ),
        (".r.x alias = (error(\"q\") // \"d\")", "q"),
        ("(.r.x, .zz[]) comments = error(\"q\")", "q"),
        (".r | .r.x line_comment = error(\"q\")", "q"),
        // `style` checks its text once, whatever the targets.
        (".r.x style = \"bogus\"", "unknown style bogus"),
        (".zz[] style = {}", "unknown style {}"),
        (".r.x style = 5", "unknown style 5"),
        (
            ".r.x style = (\"bogus\", \"double\")",
            "unknown style bogus",
        ),
    ] {
        assert_raises(filter, NO_TARGET, message)?;
    }
    Ok(())
}

#[test]
fn an_assignment_without_a_target_that_answers_is_unchanged_8141() -> Result<()> {
    for filter in [
        ".r.x style = (\"double\", \"bogus\")",
        ".r.x style = \"\"",
        ".r.x line_comment = \"x\"",
        // `anchor` checks a name per target.
        ".r.x anchor = \"a b\"",
        // `|=` evaluates its right side per target only.
        ".r.x line_comment |= error(\"q\")",
    ] {
        assert_prints(filter, NO_TARGET, NO_TARGET)?;
    }
    // A target that cannot be taken raises its own error first (yq words it `cannot index array
    // with 'x' (strconv.ParseInt: ...)`).
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".a.x line_comment = error(\"q\")", NO_TARGET, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("", "Error: Cannot index array with string \"x\"", 1)
    );
    Ok(())
}

/// Left as they were: a right side that reads the input is not evaluated for a target with no
/// node, and reads an absent key as `null`, where yq reads it as no node (recorded in
/// `docs/compliance/yq/limitations.md`).
#[test]
fn an_assignment_whose_right_side_reads_the_input_is_left_8141() -> Result<()> {
    // yq raises `aborted`.
    assert_prints(".r.x line_comment = (.b | error(key))", "r: 5\n", "r: 5\n")?;
    // yq prints `r: 5`.
    assert_prints(".r line_comment = (.b | key)", "r: 5\n", "r: 5 # b\n")
}

#[test]
fn an_in_place_assignment_without_a_target_keeps_the_file_8141() -> Result<()> {
    let text = "r: 5\na: 1 # oa\nb: 5\nc: 1\n";
    for (filter, message) in [
        (".r.x line_comment = error(\"q\")", "q"),
        (".r.x style = \"bogus\"", "unknown style bogus"),
        (
            ".[] line_comment |= (select(tag == \"!!int\") | error(.))",
            "5",
        ),
    ] {
        let target = file(text)?;
        let (stdout, stderr, code) = run_yq_files(filter, &[target.path()], &["-i"])?;
        assert_eq!(
            (
                stdout.as_str(),
                stderr.trim_end(),
                code,
                std::fs::read_to_string(target.path())?.as_str()
            ),
            ("", format!("Error: {message}").as_str(), 1, text),
            "{filter}"
        );
    }
    let target = file(text)?;
    let (stdout, stderr, code) = run_yq_files(
        ".[] line_comment |= select(. == 5)",
        &[target.path()],
        &["-i"],
    )?;
    assert_eq!(
        (
            stdout.as_str(),
            stderr.as_str(),
            code,
            std::fs::read_to_string(target.path())?.as_str()
        ),
        ("", "", 0, "r: 5 # 5\na: 1 # 5\nb: 5 # 5\nc: 1 # 5\n")
    );
    Ok(())
}

#[test]
fn an_update_target_with_no_node_keeps_the_text_before_it_8141() -> Result<()> {
    let three = "a: 1 # oa\nb: 5\nc: 1\n";
    for (filter, expected) in [
        (
            ".[] line_comment |= select(. == 5)",
            "a: 1\nb: 5 # 5\nc: 1 # 5\n",
        ),
        (
            ".[] line_comment |= select(. == 1)",
            "a: 1 # 1\nb: 5 # 1\nc: 1 # 1\n",
        ),
        (
            ".[] line_comment |= (select(. == 5) | tostring)",
            "a: 1\nb: 5 # 5\nc: 1 # 5\n",
        ),
        (
            ".[] anchor |= (select(. == 5) | \"q\\(.)\")",
            "a: &q 1 # oa\nb: &q5 5\nc: &q 1\n",
        ),
        (
            ".[] tag |= (select(. == 5) | \"!!str\")",
            "a: \"1\" # oa\nb: \"5\"\nc: \"1\"\n",
        ),
    ] {
        assert_prints(filter, three, expected)?;
    }
    assert_prints(
        ".[] style |= select(. == \"double\")",
        "a: double\nb: 1\nc: single\n",
        "a: \"double\"\nb: \"1\"\nc: \"single\"\n",
    )?;
    assert_prints(
        "(.a, .b, .c) line_comment |= select(tag == \"!!int\")",
        "a: 1\nb: 5\n",
        "a: 1 # 1\nb: 5 # 5\nc: null # 5\n",
    )
}

/// Left as they were (recorded in `docs/compliance/yq/limitations.md`): a target that yq gives the
/// text before it still loses its text here for a head, foot or `comments` write, a right side that
/// navigates, and a document with an alias.
#[test]
fn an_update_that_carries_no_text_is_left_8141() -> Result<()> {
    // yq prints `# 5` below `c: 1` too.
    assert_prints(
        ".[] head_comment |= select(. == 5)",
        "a: 1 # oa\nb: 5\nc: 1\n",
        "a: 1 # oa\nb: 5\n# 5\nc: 1\n",
    )?;
    // yq prints `y: {} # hh`.
    assert_prints(
        ".[] line_comment |= .m",
        "x: {m: hh}\ny: {}\n",
        "x: {m: hh} # hh\ny: {}\n",
    )?;
    // yq prints `b: 1 # 5`.
    assert_prints(
        ".[] line_comment |= select(. == 5)",
        "a: &p 5\nb: 1\nc: *p\n",
        "a: &p 5 # 5\nb: 1\nc: *p # 5\n",
    )
}

/// Left as they were: `tag` reads an integer as `!!float` as before where the text it gives could
/// not be placed as yq places it: a head, foot or `comments` write (#2796), and a document with an
/// alias, where yq reads the alias node's `tag` as `""`. yq writes the comments in each of these.
#[test]
fn an_integer_tag_is_read_as_before_where_its_text_cannot_be_placed_8141() -> Result<()> {
    let commented = "# h\na: 1 # old\n# f\nb: 5\n";
    let aliased = "a: &p 1\nb: 5\nc: *p\n";
    for (filter, input, expected) in [
        (
            ".[] foot_comment |= (select(tag == \"!!int\") | .)",
            commented,
            commented,
        ),
        (
            ".. foot_comment |= select(tag == \"!!int\")",
            commented,
            commented,
        ),
        (
            ".. head_comment |= select(tag == \"!!int\")",
            commented,
            "a: 1 # old\n# f\nb: 5\n",
        ),
        (
            ".a[] foot_comment |= select(tag == \"!!int\")",
            "a: [1, 5, 1]\n",
            "a: [1, 5, 1]\n",
        ),
        (
            "(.b, .a) head_comment |= select(tag == \"!!int\")",
            "a: x\nb: 2\n",
            "a: x\nb: 2\n",
        ),
        (
            ".. line_comment |= (select(. == 5) | tag)",
            aliased,
            "a: &p 1\nb: 5 # !!float\nc: *p\n",
        ),
    ] {
        assert_prints(filter, input, expected)?;
    }
    for (filter, text, kept) in [
        (
            "(.a, .b) comments |= (select(tag == \"!!int\") | .)",
            "a: 1\nb: 5\n---\na: 7\n",
            "a: 1\nb: 5\n---\na: 7\nb: null\n",
        ),
        (
            "(.a, .b, .c) line_comment |= select(tag == \"!!int\")",
            aliased,
            aliased,
        ),
    ] {
        let target = file(text)?;
        let (stdout, stderr, code) = run_yq_files(filter, &[target.path()], &["-i"])?;
        assert_eq!(
            (
                stdout.as_str(),
                stderr.as_str(),
                code,
                std::fs::read_to_string(target.path())?.as_str()
            ),
            ("", "", 0, kept),
            "{filter}"
        );
    }
    Ok(())
}

/// Left as they were (the #8198 review's rows): a document with an explicit tag, whose value here
/// no longer carries it (yq reads `!foo 5`'s `tag` as `!foo`), and a `|=` that reads a tag over a
/// string target, whose `tag` the value reads otherwise than yq where it is a quoted date or a
/// `1_000`, read `tag` as before and carry no text. yq's answers differ in each of these.
#[test]
fn a_tag_read_over_a_tagged_document_or_a_string_is_left_8141() -> Result<()> {
    for (filter, input, expected) in [
        // yq prints `a: !foo bar`.
        (
            ".[] line_comment |= select(tag == \"!!str\")",
            "a: !foo bar\nb: 1\n",
            "a: !foo bar # bar\nb: 1\n",
        ),
        // yq prints `b: 1 # 1`.
        (
            ".[] line_comment |= select(tag == \"!!int\")",
            "a: !foo 5\nb: 1\n",
            "a: !foo 5\nb: 1\n",
        ),
        // yq prints `b: 1 # true`.
        (
            ".[] line_comment |= (tag | test(\"int\"))",
            "a: !foo 5\nb: 1\n",
            "a: !foo 5 # false\nb: 1 # false\n",
        ),
        // yq prints `a: !!binary aGk=`.
        (
            ".[] line_comment |= select(tag == \"!!str\")",
            "a: !!binary aGk=\nb: 1\n",
            "a: !!binary aGk= # aGk=\nb: 1\n",
        ),
        // yq prints `# 1`, `# 1` and `# 5`.
        (
            ".[] line_comment |= select(tag == \"!!int\")",
            "a: 1\nb: x\nc: 5\n",
            "a: 1\nb: x\nc: 5\n",
        ),
        // yq prints `b: "1"`.
        (
            ".[] style |= select(type == \"!!str\")",
            "a: double\nb: 1\nc: single\n",
            "a: \"double\"\nb: 1\nc: 'single'\n",
        ),
    ] {
        assert_prints(filter, input, expected)?;
    }
    Ok(())
}
