//! A write's right side that fans out again after a union reports the earliest stage's error
//! (#9088). Over `a: 1` / `c: {}`, `.b = ((.a, .c) | (., .) | . * 2 | error("late"))` stops at
//! `. * 2` on `{}` in yq, which runs each stage over all of its inputs. That right side is run by the
//! context-list walk (#8111), which runs the stages after the union per entry and so met
//! `error("late")` on `1` first; it now runs the pipe's earlier stages again, as the document
//! route does (#8294). Captured from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = "a: 1\nc: {}\nl: [1, {}]\n";
const MULTIPLY: &str = "Error: cannot multiply !!map with !!int\n";

#[test]
fn test_9088_a_write_whose_right_side_fans_out_after_a_union_reports_the_earliest_error(
) -> Result<()> {
    for filter in [
        ".b = ((.a, .c) | (., .) | . * 2 | error(\"late\"))",
        ".b = (.l[] | (., .) | . * 2 | error(\"late\"))",
        ".b = [(.a, .c) | (., .) | . * 2 | error(\"late\")]",
        ".b = ((.l[] | (., .) | . * 2 | error(\"late\")), 5)",
        ".b = {\"k\": ((.a, .c) | (., .) | . * 2 | error(\"late\"))}",
        ".b = ((.a, .c) | (., .) | . * 2 | length)",
        "[(.l[] | (., .) | . * 2 | error(\"late\"))]",
        "(.a, .c) | (., .) | . * 2 | error(\"late\")",
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("", MULTIPLY, 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Where no earlier stage raises, the later stage's error stands.
#[test]
fn test_9088_a_later_stages_error_stands_where_no_earlier_stage_raises() -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(
        ".b = ((.a, .a) | (., .) | . * 2 | error(\"late\"))",
        DOC,
        &[],
    )?;
    assert_eq!((out.as_str(), err.as_str(), code), ("", "Error: late\n", 1));
    Ok(())
}
