//! #8212: under `--eval-all`, a key a lone `(PATH | key)` rename gives a string name that reads as
//! another type once plain (`"123"`, `"null"`, `"true"`) is quoted, as yq quotes it: the owned-value
//! route `ea` takes printed it bare (`123: 2`), an integer key where the filter wrote a string, and
//! `ea -i` wrote that into the file. A key yq prints bare is never quoted: `HELD_ROWS` pins that,
//! and `LEFT_ROWS` the rows still left bare. Every `FIXED_ROWS` and `HELD_ROWS` output was captured
//! from yq v4.53.3 (`yq ea FILTER` over the input on stdin).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_stdin;

/// `(filter, input, yq's output)`: a renamed key given a string name that reads as another type.
const FIXED_ROWS: &[(&str, &str, &str)] = &[
    (
        r#"(.t | key) = "123""#,
        "a: 1\nt: 2\n",
        "a: 1\n\"123\": 2\n",
    ),
    (
        r#"(.t | key) = "null""#,
        "a: 1\nt: 2\n",
        "a: 1\n\"null\": 2\n",
    ),
    (
        r#"(.t | key) = "true""#,
        "a: 1\nt: 2\n",
        "a: 1\n\"true\": 2\n",
    ),
    (
        r#"(.t | key) = "1.5""#,
        "a: 1\nt: 2\n",
        "a: 1\n\"1.5\": 2\n",
    ),
    (
        r#"(.t | key) = "0x1""#,
        "a: 1\nt: 2\n",
        "a: 1\n\"0x1\": 2\n",
    ),
    (r#"(.t | key) = "~""#, "a: 1\nt: 2\n", "a: 1\n\"~\": 2\n"),
    (r#"(.t | key) = """#, "a: 1\nt: 2\n", "a: 1\n\"\": 2\n"),
    (r#"(.t | key) = "01""#, "a: 1\nt: 2\n", "a: 1\n\"01\": 2\n"),
    (
        r#"(.t | key) = "2021-01-01""#,
        "a: 1\nt: 2\n",
        "a: 1\n\"2021-01-01\": 2\n",
    ),
    (
        r#"(.t | key) |= "123""#,
        "a: 1\nt: 2\n",
        "a: 1\n\"123\": 2\n",
    ),
    (
        r#"(.m[] | key) |= "0x" + ."#,
        "m:\n  a: 1\n  b: c\n",
        "m:\n  \"0xa\": 1\n  \"0xb\": c\n",
    ),
    (
        r#"(.l[].t | key) = "1""#,
        "l:\n  - t: 1\n  - t: 2\n",
        "l:\n  - \"1\": 1\n  - \"1\": 2\n",
    ),
    (
        r#"(.t | key) = "123""#,
        "a: 1\nt: 2\n---\nt: 3\nm: x\n",
        "a: 1\n\"123\": 2\n---\n\"123\": 3\nm: x\n",
    ),
    // An integer key renamed to a string.
    (r#"(.[1] | key) = "7""#, "a: 1\n1: x\n", "a: 1\n\"7\": x\n"),
];

/// `(filter, input, yq's output)`: a renamed key yq prints bare stays bare.
const HELD_ROWS: &[(&str, &str, &str)] = &[
    ("(.t | key) = 123", "a: 1\nt: 2\n", "a: 1\n123: 2\n"),
    ("(.t | key) = null", "a: 1\nt: 2\n", "a: 1\nnull: 2\n"),
    ("(.t | key) |= 1", "a: 1\nt: 2\n", "a: 1\n1: 2\n"),
    (r#"(.t | key) |= . + "1""#, "a: 1\nt: 2\n", "a: 1\nt1: 2\n"),
    (r#"(.t | key) = "a b""#, "a: 1\nt: 2\n", "a: 1\na b: 2\n"),
    (r#"(.t | key) = "x""#, "a: 1\nt: 2\n", "a: 1\nx: 2\n"),
];

/// `(filter, input, succinctly's output, yq's output)`: still bare where yq quotes. A key the
/// rename creates (`.nope`, a padded slot, a null document), a name with its old text, a right side
/// that yields several names, reads the document or binds a variable, a target with a `select`, and
/// a rename in a pipe mark nothing.
const LEFT_ROWS: &[(&str, &str, &str, &str)] = &[
    // `|=` over a key whose old text reads as another type: yq runs the right side on the integer.
    (
        r#"(.m[] | key) |= "0x" + ."#,
        "m:\n  1: a\n  b: c\n",
        "m:\n  0x1: a\n  \"0xb\": c\n",
        "m:\n  \"0x1\": a\n  \"0xb\": c\n",
    ),
    (
        r#"(.nope | key) = "5""#,
        "a: 1\n",
        "a: 1\n5: null\n",
        "a: 1\n\"5\": null\n",
    ),
    (
        r#"(.[1] | key) = "1""#,
        "a: 1\n1: x\n",
        "a: 1\n1: x\n",
        "a: 1\n\"1\": x\n",
    ),
    (
        r#"(.t | key) = ("1", "2")"#,
        "a: 1\nt: 2\n",
        "a: 1\n2: 2\n",
        "a: 1\n\"2\": 2\n",
    ),
    (
        "(.t | key) = .a",
        "a: \"1\"\nt: 2\n",
        "a: \"1\"\n1: 2\n",
        "a: \"1\"\n\"1\": 2\n",
    ),
    (
        r#"(.t | key) |= ("1" as $x | $x)"#,
        "a: 1\nt: 2\n",
        "a: 1\n1: 2\n",
        "a: 1\n\"1\": 2\n",
    ),
    (
        r#"(.[] | select(. == 2) | key) = "1""#,
        "a: 1\nt: 2\n",
        "a: 1\n1: 2\n",
        "a: 1\n\"1\": 2\n",
    ),
    (
        r#"(.l[2].t | key) = "1""#,
        "l:\n  - t: 1\n",
        "l:\n  - t: 1\n  - null\n  - 1: null\n",
        "l:\n  - t: 1\n  - null\n  - \"1\": null\n",
    ),
    (r#"(.t | key) = "1""#, "~\n", "1: null\n", "\"1\": null\n"),
    (
        r#"(.t | key) = "123" | .z = 1"#,
        "a: 1\nt: 2\n",
        "a: 1\n123: 2\nz: 1\n",
        "a: 1\n\"123\": 2\nz: 1\n",
    ),
];

/// `(filter, input, succinctly's output, yq's output)`: a key yq prints bare that this still prints
/// bare, though with other text, as before. yq runs `|=`'s right side on an integer key as the
/// integer (`. * 2` doubles it), where the owned value has only its text, so a key whose old text
/// reads as another type is not marked under `|=`; and a key with an explicit tag keeps it in yq
/// (`!foo 7: 3`), which the owned value does not carry, so a source with a tag marks nothing.
const UNMARKED_ROWS: &[(&str, &str, &str, &str)] = &[
    ("(.[1] | key) |= . * 2", "1: x\n", "11: x\n", "2: x\n"),
    ("(.[1] | key) |= . * 3", "1: x\n", "111: x\n", "3: x\n"),
    ("(.[1] | key) |= . + .", "1: x\n", "11: x\n", "2: x\n"),
    (
        "(.[123] | key) |= . * 2",
        "123: x\n",
        "123123: x\n",
        "246: x\n",
    ),
    (
        "(.[] | key) |= . * 2",
        "a: 1\n1: x\n",
        "aa: 1\n11: x\n",
        "aa: 1\n2: x\n",
    ),
    (
        "(.m[1] | key) |= . * 2",
        "m:\n  1: x\n",
        "m:\n  11: x\n",
        "m:\n  2: x\n",
    ),
    (
        r#"(.u | key) = "7""#,
        "!foo u: 3\n",
        "7: 3\n",
        "!foo 7: 3\n",
    ),
];

fn ea(filter: &str, input: &str, extra: &[&str]) -> Result<(String, i32)> {
    let mut args = vec!["ea"];
    args.extend_from_slice(extra);
    run_yq_stdin(filter, input, &args)
}

#[test]
fn ea_quotes_a_key_renamed_to_a_typed_string_8212() -> Result<()> {
    for (filter, input, expected) in FIXED_ROWS.iter().chain(HELD_ROWS) {
        let (stdout, code) = ea(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "ea {filter}");
        // `-P` keeps the mark: yq prints the same.
        let (stdout, code) = ea(filter, input, &["-P"])?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "ea -P {filter}");
    }
    Ok(())
}

#[test]
fn ea_leaves_the_other_renames_as_before_8212() -> Result<()> {
    for (filter, input, expected, _yq) in LEFT_ROWS {
        let (stdout, code) = ea(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "ea {filter}");
    }
    // A rename yq answers with a repeated key fails here, as before, and marks nothing.
    let (stdout, code) = ea(r#"(.t | key) = "a""#, "a: 1\nt: 2\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("", 1));
    Ok(())
}

/// JSON and properties output spell a key the same either way, as yq does.
#[test]
fn ea_json_and_props_are_unchanged_8212() -> Result<()> {
    let (stdout, code) = ea(
        r#"(.t | key) = "123""#,
        "a: 1\nt: 2\n",
        &["-o", "json", "-I0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("{\"a\":1,\"123\":2}\n", 0));
    let (stdout, code) = ea(r#"(.t | key) = "null""#, "a: 1\nt: 2\n", &["-o", "props"])?;
    assert_eq!((stdout.as_str(), code), ("a = 1\nnull = 2\n", 0));
    Ok(())
}

/// `ea -i` writes the quoted key into the file, so it reads back as a string.
#[test]
fn ea_inplace_writes_the_quoted_key_8212() -> Result<()> {
    for (filter, input, expected) in [
        (
            r#"(.t | key) = "123""#,
            "a: 1\nt: 2\n",
            "a: 1\n\"123\": 2\n",
        ),
        (
            r#"(.t | key) = "null""#,
            "a: 1\nt: 2\n---\nt: 3\n",
            "a: 1\n\"null\": 2\n---\n\"null\": 3\n",
        ),
        ("(.t | key) = 123", "a: 1\nt: 2\n", "a: 1\n123: 2\n"),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{input}")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "ea", "-i", filter])
            .arg(file.path())
            .stdin(Stdio::null())
            .output()?;
        assert!(output.status.success(), "ea -i {filter}");
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            expected,
            "ea -i {filter}"
        );
    }
    let (written, _) = ea(r#"(.t | key) = "123""#, "a: 1\nt: 2\n", &[])?;
    let (types, code) = run_yq_stdin("keys | map(type)", &written, &[])?;
    assert_eq!((types.as_str(), code), ("- '!!str'\n- '!!str'\n", 0));
    Ok(())
}

#[test]
fn ea_marks_no_integer_key_under_update_nor_a_tagged_source_8212() -> Result<()> {
    for (filter, input, expected, _yq) in UNMARKED_ROWS {
        let (stdout, code) = ea(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*expected, 0), "ea {filter}");
        let mut file = NamedTempFile::new()?;
        write!(file, "{input}")?;
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "ea", "-i", filter])
            .arg(file.path())
            .stdin(Stdio::null())
            .output()?;
        assert!(output.status.success(), "ea -i {filter}");
        assert_eq!(
            std::fs::read_to_string(file.path())?,
            *expected,
            "ea -i {filter}"
        );
    }
    Ok(())
}
