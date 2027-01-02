//! #10213: `-o json -r` prints a scalar's own text, as yq does. Every expected value is captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "a: True\nb: FALSE\nc: ~\nd: Null\ne: NULL\nf:\ng: .5\nh: 5.\ni: -0\n\
                   j: 1e3\nk: \"x y\"\nl: !!float 3\nm: null\nn: true\no: -0.0\n";

#[test]
fn test_raw_json_output_prints_the_scalars_own_text_10213() -> Result<()> {
    let (out, code) = run_yq_stdin(".[]", DOC, &["-o=json", "-r"])?;
    let expected = "True\nFALSE\n~\nNull\nNULL\n\n.5\n5.\n-0\n1e3\nx y\n3\nnull\ntrue\n-0.0\n";
    assert_eq!((out.as_str(), code), (expected, 0));
    Ok(())
}

#[test]
fn test_raw_json_output_of_computed_numbers_10213() -> Result<()> {
    let (out, code) = run_yq_stdin("1.5 + 1.5, .g * -1, .i + .i", DOC, &["-o=json", "-r"])?;
    assert_eq!((out.as_str(), code), ("3\n-0.5\n-0\n", 0));
    Ok(())
}

#[test]
fn test_raw_json_output_of_json_input_keeps_numbers_formatted_10213() -> Result<()> {
    let input = "[true, null, 1.0, 1e3]\n";
    let (out, code) = run_yq_stdin(".[]", input, &["-p=json", "-o=json", "-r"])?;
    assert_eq!((out.as_str(), code), ("true\nnull\n1\n1000\n", 0));
    Ok(())
}

#[test]
fn test_json_output_without_raw_still_encodes_10213() -> Result<()> {
    let (out, code) = run_yq_stdin("[.a, .c, .g]", DOC, &["-o=json", "-I=0"])?;
    assert_eq!((out.as_str(), code), ("[true,null,0.5]\n", 0));
    Ok(())
}
