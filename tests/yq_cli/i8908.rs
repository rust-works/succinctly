//! #8908: `--front-matter=process` writes the body after the filter's results, so yq v4.53.3
//! writes nothing at all when the filter fails or selects nothing. Every expected output was
//! captured from it.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const MAP: &str = "---\na: 1\n---\nbody one\n";

fn process(filter: &str, args: &[&str], input: &str) -> Result<(String, i32)> {
    let mut all = vec!["--front-matter=process"];
    all.extend_from_slice(args);
    let (stdout, _, code) = run_yq_stdin_with_stderr(filter, input, &all)?;
    Ok((stdout, code))
}

#[test]
fn no_body_after_an_encoder_that_refuses_the_front_matter_8908() -> Result<()> {
    for (format, input) in [
        ("csv", MAP),
        ("tsv", MAP),
        ("base64", MAP),
        ("uri", MAP),
        ("base64", "---\n- a\n---\nbody\n"),
    ] {
        let got = process(".", &["-o", format], input)?;
        assert_eq!(got, (String::new(), 1), "-o {format} over {input:?}");
    }
    Ok(())
}

#[test]
fn no_body_after_a_filter_that_fails_or_selects_nothing_8908() -> Result<()> {
    for (filter, code) in [
        ("error(\"x\")", 1),
        (".a, error(\"late\")", 1),
        ("select(false)", 0),
        ("del(.)", 0),
        (".[] | select(. > 5)", 0),
    ] {
        let got = process(filter, &[], MAP)?;
        assert_eq!(got, (String::new(), code), "{filter}");
    }
    Ok(())
}

#[test]
fn the_body_follows_results_8908() -> Result<()> {
    for (filter, expected) in [
        (".", "---\na: 1\n---\nbody one\n"),
        (".zz", "null\n---\nbody one\n"),
    ] {
        let got = process(filter, &[], MAP)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}
