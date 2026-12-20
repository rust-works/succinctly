//! #9441: a tag written onto a scalar leaves the text it was written with, as yq does: a quoted
//! `!!float "-0"` kept its sign, and `tag =` over a `!!float 0x1F`, a `!!bool maybe` or a `!!int -0`
//! printed the value (`31`, `false`, `0`) where yq prints the text under the new tag. A quoted
//! scalar whose tag is cleared is the string it was written as (`!!int "0"` is `"0"`). Every
//! expected output was captured from yq v4.53.3.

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
fn a_tag_write_keeps_the_text_the_value_does_not_hold_9441() -> Result<()> {
    for (input, flags, filter, expected) in [
        (
            "a: !!float \"-0\"\n",
            &[][..],
            ".b = 1",
            "a: !!float \"-0\"\nb: 1\n",
        ),
        ("a: !!float \"-0\"\n", &["-P"][..], ".", "a: -0\n"),
        (
            "a: !!float \"-0\"\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int \"-0\"\n",
        ),
        (
            "a: !!float \"-0\"\n",
            &[][..],
            ".a tag=\"!x\"",
            "a: !x \"-0\"\n",
        ),
        ("a: !!float \"-0\"\n", &[][..], ".a tag=\"\"", "a: \"-0\"\n"),
        (
            "a: !!float \"-0\"\n",
            &[][..],
            ".a tag=\"!!str\"",
            "a: !!str \"-0\"\n",
        ),
        (
            "a: !!float '-0'\n",
            &[][..],
            ".b = 1",
            "a: !!float '-0'\nb: 1\n",
        ),
        ("a: !!float '-0'\n", &["-P"][..], ".", "a: -0\n"),
        (
            "a: !!float '-0'\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int '-0'\n",
        ),
        (
            "a: !!float '-0'\n",
            &[][..],
            ".a tag=\"!x\"",
            "a: !x '-0'\n",
        ),
        ("a: !!float '-0'\n", &[][..], ".a tag=\"\"", "a: '-0'\n"),
        (
            "a: !!float '-0'\n",
            &[][..],
            ".a tag=\"!!str\"",
            "a: !!str '-0'\n",
        ),
        (
            "a: !!float 0x1F\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int 0x1F\n",
        ),
        (
            "a: !!float 0x1F\n",
            &[][..],
            ".a tag=\"!!float\"",
            "a: !!float 0x1F\n",
        ),
        (
            "a: !!float 0x1F\n",
            &[][..],
            ".a tag=\"!!bool\"",
            "a: !!bool 0x1F\n",
        ),
        (
            "a: !!float 0x1F\n",
            &[][..],
            ".a tag=\"!x\"",
            "a: !x 0x1F\n",
        ),
        ("a: !!float 0x1F\n", &[][..], ".a tag=\"\"", "a: 0x1F\n"),
        (
            "a: !!float +1\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int +1\n",
        ),
        (
            "a: !!float +1\n",
            &[][..],
            ".a tag=\"!!float\"",
            "a: !!float +1\n",
        ),
        (
            "a: !!float +1\n",
            &[][..],
            ".a tag=\"!!bool\"",
            "a: !!bool +1\n",
        ),
        ("a: !!float +1\n", &[][..], ".a tag=\"!x\"", "a: !x +1\n"),
        ("a: !!float +1\n", &[][..], ".a tag=\"\"", "a: +1\n"),
        (
            "a: !!float 01\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int 01\n",
        ),
        (
            "a: !!float 01\n",
            &[][..],
            ".a tag=\"!!float\"",
            "a: !!float 01\n",
        ),
        (
            "a: !!float 01\n",
            &[][..],
            ".a tag=\"!!bool\"",
            "a: !!bool 01\n",
        ),
        ("a: !!float 01\n", &[][..], ".a tag=\"!x\"", "a: !x 01\n"),
        ("a: !!float 01\n", &[][..], ".a tag=\"\"", "a: 01\n"),
        (
            "a: !!bool maybe\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int maybe\n",
        ),
        (
            "a: !!bool maybe\n",
            &[][..],
            ".a tag=\"!!float\"",
            "a: !!float maybe\n",
        ),
        (
            "a: !!bool maybe\n",
            &[][..],
            ".a tag=\"!!bool\"",
            "a: !!bool maybe\n",
        ),
        (
            "a: !!bool maybe\n",
            &[][..],
            ".a tag=\"!x\"",
            "a: !x maybe\n",
        ),
        ("a: !!bool maybe\n", &[][..], ".a tag=\"\"", "a: maybe\n"),
        (
            "a: !!null 0x1F\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int 0x1F\n",
        ),
        (
            "a: !!null 0x1F\n",
            &[][..],
            ".a tag=\"!!float\"",
            "a: !!float 0x1F\n",
        ),
        (
            "a: !!null 0x1F\n",
            &[][..],
            ".a tag=\"!!bool\"",
            "a: !!bool 0x1F\n",
        ),
        ("a: !!null 0x1F\n", &[][..], ".a tag=\"!x\"", "a: !x 0x1F\n"),
        ("a: !!null 0x1F\n", &[][..], ".a tag=\"\"", "a: 0x1F\n"),
        (
            "a: !!int -0\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int -0\n",
        ),
        (
            "a: !!int -0\n",
            &[][..],
            ".a tag=\"!!float\"",
            "a: !!float -0\n",
        ),
        (
            "a: !!int -0\n",
            &[][..],
            ".a tag=\"!!bool\"",
            "a: !!bool -0\n",
        ),
        ("a: !!int -0\n", &[][..], ".a tag=\"!x\"", "a: !x -0\n"),
        ("a: !!int -0\n", &[][..], ".a tag=\"\"", "a: -0\n"),
        (
            "a: !!float \"0x1F\"\n",
            &[][..],
            ".a tag=\"!!int\"",
            "a: !!int \"0x1F\"\n",
        ),
        (
            "a: !!float \"0x1F\"\n",
            &[][..],
            ".a tag=\"!!float\"",
            "a: !!float \"0x1F\"\n",
        ),
        (
            "a: !!float \"0x1F\"\n",
            &[][..],
            ".a tag=\"!!bool\"",
            "a: !!bool \"0x1F\"\n",
        ),
        (
            "a: !!float \"0x1F\"\n",
            &[][..],
            ".a tag=\"!x\"",
            "a: !x \"0x1F\"\n",
        ),
        (
            "a: !!float \"0x1F\"\n",
            &[][..],
            ".a tag=\"\"",
            "a: \"0x1F\"\n",
        ),
        ("a: !!int \"0\"\n", &[][..], ".a tag=\"\"", "a: \"0\"\n"),
        (
            "a: !!float \"1.5\"\n",
            &[][..],
            ".a tag=\"\"",
            "a: \"1.5\"\n",
        ),
        ("a: !!int '01'\n", &[][..], ".a tag=\"\"", "a: '01'\n"),
        ("a: !!bool \"0\"\n", &[][..], ".a tag=\"\"", "a: \"0\"\n"),
        (
            "a: !!null \"maybe\"\n",
            &[][..],
            ".a tag=\"\"",
            "a: \"maybe\"\n",
        ),
        ("a: !!float 0\n", &[][..], ".a tag=\"\"", "a: 0\n"),
        ("a: !!float -0\n", &[][..], ".a tag=\"\"", "a: -0\n"),
        ("a: !x -0\n", &[][..], ".a tag=\"\"", "a: -0\n"),
    ] {
        check(flags, filter, input, expected)?;
    }
    Ok(())
}
