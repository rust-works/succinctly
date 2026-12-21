//! #9286: a tagged scalar's text is kept where its value does not hold it: a `!!float` written as
//! an integer (`0x1F`, `+1`, `01`) and a quoted `!!int "-0"` were rewritten by `-P` and by any
//! write; `-P` also kept the quotes of a tagged empty string and of a `!!merge` scalar, which yq
//! writes without. Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

/// `succinctly yq flags filter` over `input` prints `expected`.
fn check(flags: &[&str], filter: &str, input: &str, expected: &str) -> Result<()> {
    let (output, code) = run_yq_stdin(filter, input, flags)?;
    assert_eq!(
        (output.as_str(), code),
        (expected, 0),
        "{flags:?} {filter} {input:?}"
    );
    Ok(())
}

#[test]
fn a_float_written_as_an_integer_keeps_its_text_9286() -> Result<()> {
    for text in ["0x1F", "+1", "01", "0o7", "9223372036854775807"] {
        let input = format!("a: !!float {text}\n");
        check(&["-P"], ".", &input, &input)?;
        check(&[], ".b = 1", &input, &format!("{input}b: 1\n"))?;
        check(&[], ".a |= .", &input, &input)?;
        check(&["-P"], ".a", &input, &format!("{text}\n"))?;
    }
    check(
        &[],
        ".b = .a",
        "a: !!float 0x1F\n",
        "a: !!float 0x1F\nb: !!float 0x1F\n",
    )?;
    check(&["-P"], ".", "- !!float +1\n", "- !!float +1\n")?;
    check(
        &["-P"],
        ".",
        "a: !!float 0x1F # c\n",
        "a: !!float 0x1F # c\n",
    )?;
    Ok(())
}

#[test]
fn a_quoted_number_the_value_does_not_hold_keeps_its_text_9286() -> Result<()> {
    for (input, plain) in [
        ("a: !!float \"0x1F\"\n", "a: !!float 0x1F\n"),
        ("a: !!int \"-0\"\n", "a: !!int -0\n"),
    ] {
        check(&["-P"], ".", input, plain)?;
        check(&[], ".b = 1", input, &format!("{input}b: 1\n"))?;
    }
    Ok(())
}

#[test]
fn a_written_value_drops_the_old_text_9286() -> Result<()> {
    check(&[], ".a = 31", "a: !!float 0x1F\n", "a: 31\n")?;
    check(&[], ".a = 7", "a: !!int \"-0\"\n", "a: !!int \"7\"\n")?;
    Ok(())
}

#[test]
fn pretty_print_unquotes_tagged_empty_and_merge_scalars_9286() -> Result<()> {
    for (input, expected) in [
        ("a: !!int \"\"\n", "a: !!int\n"),
        ("a: !!float \"\"\n", "a: !!float\n"),
        ("a: !x \"\"\n", "a: !x\n"),
        ("a: !!map \"\"\n", "a: !!map\n"),
        ("a: !!merge \"\"\n", "a: !!merge\n"),
        ("a: !!str \"\"\n", "a: \"\"\n"),
        ("a: !!merge \"Null\"\n", "a: !!merge Null\n"),
        ("a: !!merge \"1\"\n", "a: !!merge 1\n"),
        ("a: !!merge \"<<\"\n", "a: !!merge <<\n"),
        ("a: !!merge \"a: b\"\n", "a: !!merge 'a: b'\n"),
        ("!!merge \"<<\": x\n", "!!merge <<: x\n"),
        ("!!merge \"Null\": x\n", "!!merge Null: x\n"),
        ("!!int \"\": x\n", "!!int '': x\n"),
        ("!x \"\": x\n", "!x '': x\n"),
    ] {
        check(&["-P"], ".", input, expected)?;
    }
    Ok(())
}
