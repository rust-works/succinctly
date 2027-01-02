//! #10222: integer arithmetic and ordering inside a write refuse an integer in `[2^63, 2^64)`, as
//! yq's `strconv.ParseInt` does, where they wrote a rounded float over it. Every row is captured
//! from yq v4.53.3.

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: 12345678901234567890\nb: 2\nf: 1.5\nn: {x: 12345678901234567890, y: 3}\nl: [12345678901234567890, 1]\n";

fn refusal(text: &str) -> String {
    format!("Error: strconv.ParseInt: parsing \"{text}\": value out of range")
}

/// Runs `filter` over `doc` and expects exit 1, nothing on stdout, and `want` as the error.
fn refuses(doc: &str, filter: &str, args: &[&str], want: &str) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
    let first = err.lines().next().unwrap_or("");
    assert_eq!(
        (out.as_str(), first, code),
        ("", want, 1),
        "{filter} {args:?} over {doc:?}"
    );
    Ok(())
}

#[test]
fn a_write_refuses_arithmetic_on_an_integer_past_i64_10222() -> Result<()> {
    let want = refusal("12345678901234567890");
    for filter in [
        ".a += 1",
        ".a -= 1",
        ".a *= 2",
        ".a += .a",
        ".a |= . + 1",
        ".a |= 1 + .",
        ".a |= 10 - .",
        ".a |= . % 7",
        ".b += .a",
        ".b = .a + 1",
        ".b = (.a | . + 1)",
        ".b = [.a + 1]",
        ".b = .a * .b",
        ".b = 0x10 + .a",
        ".n |= map_values(. + 1)",
        ".n |= with_entries(.value += 1)",
        ".l |= map(. + 1)",
        ".l[] += 1",
        "with(.a; . += 1)",
        "with(.n; .x += 1 | .y += 1)",
        "sort_keys(.) | .a += 1",
        "del(.b) | .a += 1",
        ".b = (.a as $x | $x + 1)",
        ".b = (.l[] as $i ireduce (0; . + $i))",
    ] {
        refuses(DOC, filter, &[], &want)?;
    }
    for args in [&["-P"][..], &["-o", "json"][..]] {
        refuses(DOC, ".a += 1", args, &want)?;
    }
    Ok(())
}

#[test]
fn a_write_refuses_ordering_an_integer_past_i64_10222() -> Result<()> {
    let want = refusal("12345678901234567890");
    for filter in [
        ".b = .a > 1",
        ".b = .a <= .b",
        ".a |= (. > 1)",
        ".b = ([.a, 1] | min)",
        ".b = ([.a, 1] | max)",
    ] {
        refuses(DOC, filter, &[], &want)?;
    }
    Ok(())
}

/// A built value keeps the digits of the node it was made from.
#[test]
fn a_built_value_refuses_as_its_node_does_10222() -> Result<()> {
    let want = refusal("12345678901234567890");
    for filter in [
        "[.a] | .[0] + 1",
        "{\"k\": .a} | .k + 1",
        ".l[] as $i ireduce (0; . + $i)",
    ] {
        refuses(DOC, filter, &[], &want)?;
    }
    Ok(())
}

/// The range is go-yaml's: an unsigned integer past `i64` that `ParseUint` reads, a leading `0`
/// being octal, under no tag or a custom one.
#[test]
fn the_refused_range_is_the_unsigned_one_10222() -> Result<()> {
    for text in [
        "9223372036854775808",
        "18446744073709551615",
        "01777777777777777777777",
    ] {
        refuses(&format!("a: {text}\n"), ".a += 1", &[], &refusal(text))?;
    }
    let doc = "a: !foo 12345678901234567890\n";
    refuses(doc, ".a += 1", &[], &refusal("12345678901234567890"))?;
    for (text, want) in [
        ("9223372036854775807", "-9223372036854775808"),
        ("18446744073709551616", "1.8446744073709552e+19"),
        ("-9223372036854775809", "-9.223372036854776e+18"),
        ("+9223372036854775808", "9.223372036854776e+18"),
        ("99999999999999999999999", "1e+23"),
        ("9223372036854775808.0", "9.223372036854776e+18"),
        ("1e30", "1e+30"),
    ] {
        let (out, code) = run_yq_stdin(".a += 1", &format!("a: {text}\n"), &[])?;
        assert_eq!(
            (out.as_str(), code),
            (&*format!("a: {want}\n"), 0),
            "{text}"
        );
    }
    Ok(())
}

/// A float beside it makes yq read both as floats, and so does `/`; a string, a list, `==` and an
/// operand that is not there read no number.
#[test]
fn what_yq_computes_with_the_digits_is_unchanged_10222() -> Result<()> {
    let doc = "a: 12345678901234567890\nb: 2\nf: 1.5\n";
    for (filter, a, b) in [
        (".a += 1.5", "1.2345678901234567e+19", "2"),
        (".a *= 1.5", "1.851851835185185e+19", "2"),
        (".a += .f", "1.2345678901234567e+19", "2"),
        (".a += .b / 2", "1.2345678901234567e+19", "2"),
        (".a |= . / 2", "6.172839450617284e+18", "2"),
        (".a *= 1.0 | .a += 1", "1.2345678901234567e+19", "2"),
        (".a += 0.5 | .b = 2", "1.2345678901234567e+19", "2"),
        ("with(.a; . *= 1.0)", "1.2345678901234567e+19", "2"),
        (".a += \"x\"", "12345678901234567890x", "2"),
        (".b = (.a > 1.5)", "12345678901234567890", "true"),
        (".b = (.a == .a)", "12345678901234567890", "true"),
        (
            ".b = (.zz + .a)",
            "12345678901234567890",
            "12345678901234567890",
        ),
        (".b += 1", "12345678901234567890", "3"),
        (".a = 1 | .a += 1", "2", "2"),
        (".b.x = .a + 1", "12345678901234567890", "2"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        let want = format!("a: {a}\nb: {b}\nf: 1.5\n");
        assert_eq!((out.as_str(), code), (want.as_str(), 0), "{filter}");
    }
    Ok(())
}

/// The same digits are a float to yq from JSON, under `!!float` and out of `to_number`, and a write
/// of arithmetic on an alias raises nothing.
#[test]
fn digits_yq_holds_as_a_float_are_computed_with_10222() -> Result<()> {
    let big = "12345678901234567890";
    let sum = "1.2345678901234567e+19";
    let json = format!("{{\"a\": {big}}}");
    for filter in [".a += 1", ".a |= . + 1"] {
        let (out, code) = run_yq_stdin(filter, &json, &["-p", "json", "-o", "yaml"])?;
        assert_eq!((out, code), (format!("a: {sum}\n"), 0), "{filter}");
    }
    for (doc, filter, want) in [
        (
            format!("a: !!float {big}\n"),
            ".a += 1",
            format!("a: !!float {sum}\n"),
        ),
        (
            format!("a: {big}\n"),
            ".a tag = \"!!float\" | .a += 1",
            format!("a: {sum}\n"),
        ),
        (
            format!("a: \"{big}\"\nb: 1\n"),
            ".b = (.a | to_number | . + 1)",
            format!("a: \"{big}\"\nb: {sum}\n"),
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!((out, code), (want, 0), "{filter} over {doc:?}");
    }
    let (_, code) = run_yq_stdin(".b += 1", &format!("a: &x {big}\nb: *x\n"), &[])?;
    assert_eq!(code, 0);
    Ok(())
}

#[test]
fn an_in_place_write_leaves_the_file_10222() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let path = dir.path().join("f.yaml");
    std::fs::write(&path, DOC)?;
    let name = path.to_string_lossy();
    for filter in [".a += 1", ".n |= map_values(. + 1)"] {
        let (out, code) = run_yq_file(filter, &name, &["-i"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert_eq!(std::fs::read_to_string(&path)?, DOC, "{filter}");
    }
    Ok(())
}
