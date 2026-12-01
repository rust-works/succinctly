//! #8053: a bracket written right after a collection, an object, a variable or parentheses, with
//! no `.` before it (`[1][0]`, `$v[0]`, `([1, 2])[1]`), after a stage that matched nothing.
//!
//! yq runs a literal or a constructor once after such a stage (#6943), and the parser spelled
//! `[1][0]` as `[1] | .[0]`, so `[select(false) | [1][0]]` was `[null]`. yq's lexer reads the
//! dotless bracket as `TRAVERSE_ARRAY` on the term, whose keys are evaluated over the term's own
//! context. That context is empty there, so there are no keys, and yq splats what the term builds
//! over it: a collection is `[]` there and splats into nothing, an object into its members. A slice
//! still slices it, and a bracket after a `.` step is `| .[0]` as before. A variable that a collect
//! or a `map` reads once over its list keeps its old answer (docs/compliance/yq/limitations.md);
//! the rows with one here pin that nothing changed where succinctly already agreed with yq.
//!
//! Every row was captured from yq v4.53.3. `succinctly jq` is unchanged.

use anyhow::Result;

use std::io::Write;

use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_files, run_yq_stdin};

const DOC: &str = "b: [5, 6]\nc: {x: 2, y: 7}\nr: 0\n";

fn null_input(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, "", &["-n", "-o=json", "-I0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    Ok(())
}

fn over_doc(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, expected) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    Ok(())
}

/// A collection is `[]` over the empty context, and its splat is nothing.
#[test]
fn a_dotless_bracket_after_a_collection_splats_nothing_8053() -> Result<()> {
    null_input(&[
        ("[select(false) | [1][0]]", "[]"),
        ("[select(false) | [1,2][1]]", "[]"),
        ("[select(false) | [1][0]?]", "[]"),
        ("[select(false) | [1,2][]]", "[]"),
        ("[select(false) | [[1,2]][0][1]]", "[]"),
        ("[select(false) | ([1,2])[0]]", "[]"),
        ("[select(false) | (1,2)[0]]", "[]"),
        ("[select(false) | (1)[0]]", "[]"),
        ("[select(false) | (1 as $x | [$x])[0]]", "[]"),
        ("[(1,2) | select(false) | [1][0]]", "[]"),
    ])
}

/// A later constant still runs once when the splat answered nothing, as after any empty stage.
#[test]
fn a_constant_after_an_empty_splat_still_re_emits_8053() -> Result<()> {
    null_input(&[
        ("[select(false) | [1][0] | 3]", "[3]"),
        ("[select(false) | [1][0], 9]", "[9]"),
    ])?;
    over_doc(&[
        (
            ".r = (.b[] | select(. > 9) | [1][0] | 3)",
            "{\"b\":[5,6],\"c\":{\"x\":2,\"y\":7},\"r\":3}",
        ),
        (
            ".r = (.b[] | select(. > 9) | (1 as $x | [$x])[0] | 3)",
            "{\"b\":[5,6],\"c\":{\"x\":2,\"y\":7},\"r\":3}",
        ),
        (
            ".c | map_values(select(false) | [1,2][0] | 3)",
            "{\"x\":3,\"y\":3}",
        ),
        (
            ".c | with_entries(.value = (select(false) | [][0] | 3))",
            "{\"x\":3,\"y\":3}",
        ),
        (
            ".r as $s | .c | map_values(.b[] | select(. > 9) | $s[0] | 3)",
            "{\"x\":3,\"y\":3}",
        ),
        (
            ".r as $s | .c | map_values(select(false) | $s[0] | 3)",
            "{\"x\":3,\"y\":3}",
        ),
        // A union branch keeps its order.
        (
            ".b as $v | .c | map_values(select(false) | $v[0], 9)",
            "{\"x\":5,\"y\":5}",
        ),
        (
            ".b as $v | .b[] |= (select(false) | $v[0], 9)",
            "{\"b\":[5,5],\"c\":{\"x\":2,\"y\":7},\"r\":0}",
        ),
    ])
}

/// An object splats into its members.
#[test]
fn a_dotless_bracket_after_an_object_splats_its_members_8053() -> Result<()> {
    null_input(&[
        ("[select(false) | {\"a\":1,\"b\":2}[\"a\"]]", "[1,2]"),
        ("[select(false) | {\"a\":1,\"b\":2}[\"zz\"]]", "[1,2]"),
        ("[select(false) | {\"a\":{\"b\":1}}[\"a\"][\"b\"]]", "[1]"),
        ("[select(false) | {\"a\":[1,2]}[\"a\"]]", "[[]]"),
        ("[select(false) | ({\"a\":1} as $x | $x)[0]]", "[1]"),
        ("[(1,2) | select(false) | {\"a\":3}[\"a\"]]", "[3]"),
    ])
}

/// A slice slices the term's answer, and a bracket after a `.` step is the plain `| .[0]`.
#[test]
fn a_slice_or_a_dotted_bracket_is_unchanged_8053() -> Result<()> {
    null_input(&[
        ("[select(false) | [1,2][1:]]", "[[]]"),
        ("[select(false) | [1,2][0:1][0]]", "[]"),
        ("[5,6] as $v | [select(false) | $v[0:1]]", "[[5]]"),
        ("[select(false) | [1].[0]]", "[null]"),
        ("[select(false) | [1] | .[0]]", "[null]"),
        ("[select(false) | {\"a\":{\"b\":1}}.a[\"b\"]]", "[1]"),
        ("[select(false) | {\"a\":[1,2]}.a[0]]", "[null]"),
        ("[(select(false) | [1])[0]]", "[null]"),
    ])
}

/// Over a context with nodes the bracket indexes the term, as before.
#[test]
fn a_dotless_bracket_over_nodes_indexes_8053() -> Result<()> {
    null_input(&[
        ("[1][0]", "1"),
        ("[1,2][1]", "2"),
        ("[1][0:1]", "[1]"),
        ("{\"a\":1}[\"a\"]", "1"),
        ("[5,6] as $v | $v[1]", "6"),
        ("[(({\"a\":1})[0]) + 1]", "[1]"),
        ("[([1][5]) + 1]", "[1]"),
    ])?;
    let (stdout, code) = run_yq_stdin("(1)[0]", "", &["-n", "-o=json", "-I0"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    Ok(())
}

/// The rule holds on the right side of writes and in `map`, `map_values` and `with_entries`.
#[test]
fn the_rule_holds_in_writes_8053() -> Result<()> {
    over_doc(&[
        (
            ".r = (.b[] | select(. > 9) | [1][0])",
            "{\"b\":[5,6],\"c\":{\"x\":2,\"y\":7},\"r\":0}",
        ),
        (
            ".r = (.b[] | select(. > 9) | {\"p\":1,\"q\":2}[\"p\"])",
            "{\"b\":[5,6],\"c\":{\"x\":2,\"y\":7},\"r\":2}",
        ),
        (
            ".b[] |= (select(. > 5) | [1][0])",
            "{\"b\":[5,1],\"c\":{\"x\":2,\"y\":7},\"r\":0}",
        ),
        (
            ".b[] |= (select(. > 5) | [1].[0])",
            "{\"b\":[null,1],\"c\":{\"x\":2,\"y\":7},\"r\":0}",
        ),
        (
            ".c[] |= (select(. > 5) | {\"p\":1}[\"p\"])",
            "{\"b\":[5,6],\"c\":{\"x\":1,\"y\":1},\"r\":0}",
        ),
        (
            ".c | with_entries(.value = (select(false) | {\"p\":4}[\"p\"]))",
            "{\"x\":4,\"y\":4}",
        ),
        (".b | map(select(. > 5) | [1][0])", "[1]"),
        (
            ".r = (.b[] | select(. > 9) | [1,2][1:])",
            "{\"b\":[5,6],\"c\":{\"x\":2,\"y\":7},\"r\":[]}",
        ),
        (
            "del(.b[] | select(false) | [1][0])",
            "{\"b\":[5,6],\"c\":{\"x\":2,\"y\":7},\"r\":0}",
        ),
    ])
}

/// A candidate that reads path context still declines when a dotless bracket follows it, as it did
/// on main, which matches yq at a position: the node's own value is left alone.
#[test]
fn a_path_reading_candidate_before_a_dotless_bracket_declines_8053() -> Result<()> {
    for (filter, expected) in [
        (".c | map(. = (select(false) | {\"k\": key}[0]))", "[2,7]"),
        (".c | map(. = (select(false) | {\"k\": path}[0]))", "[2,7]"),
        (".c | map(. = (select(false) | [key][0]))", "[2,7]"),
        (
            ".c | with_entries(.value = (select(false) | {\"k\": key}[0]))",
            "{\"x\":2,\"y\":7}",
        ),
        (
            ".c | with_entries(.value = (select(false) | {\"k\": key}[\"j\"]))",
            "{\"x\":2,\"y\":7}",
        ),
        (
            ".c | to_entries | map(.value = (select(false) | {\"k\": key}[0]))",
            "[{\"key\":\"x\",\"value\":2},{\"key\":\"y\",\"value\":7}]",
        ),
        (
            ".c | to_entries | map(.value = (select(false) | {key: 1}[0]))",
            "[{\"key\":\"x\",\"value\":2},{\"key\":\"y\",\"value\":7}]",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, "c: {x: 2, y: 7}\n", &["-o=json", "-I0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    let mut file = NamedTempFile::new()?;
    write!(file, "c: {{x: 2, y: 7}}\n")?;
    let filter = "with(.c; .x = (select(false) | {\"k\": key}[0]))";
    let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(std::fs::read_to_string(file.path())?, "c: {x: 2, y: 7}\n");
    Ok(())
}

/// jq has no empty-stage rule and reads `[1][0]` as an index.
#[test]
fn jq_is_unchanged_8053() -> Result<()> {
    for (filter, expected) in [
        ("[select(false) | [1][0]]", "[]"),
        ("[1][0]", "1"),
        ("[5,6] as $v | $v[1]", "6"),
        ("{\"a\":1}[\"a\"]", "1"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, "null", &["-c"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(stdout, format!("{expected}\n"), "{filter}");
    }
    Ok(())
}
