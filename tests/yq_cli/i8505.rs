//! #8505: `--eval-all` answered `line` and `column` in the editor's numbering, counting the header
//! yq slurps off (leading comments, blank lines, directives, `---`), where yq and the run without
//! `--eval-all` count from the first content line.
//!
//! Expected values are captured from yq v4.53.3 (Homebrew).

use anyhow::Result;

use crate::run_yq_stdin;

#[test]
fn eval_all_counts_lines_from_the_first_content_line_8505() -> Result<()> {
    for (input, expected) in [
        (
            "# h\n\nx: 1\ny: [2, 3]\n",
            "[[1,1],[1,4],[2,4],[2,5],[2,8]]\n",
        ),
        (
            "%YAML 1.2\n---\n# c\n\na: 1\n---\nb: 2\n",
            "[[1,1],[1,4],[3,1],[3,4]]\n",
        ),
        ("--- 42\n", "[[1,1]]\n"),
    ] {
        for args in [
            &["--eval-all", "-o=json", "-I=0"][..],
            &["-o=json", "-I=0"][..],
        ] {
            // Without `--eval-all` each document answers on a line of its own, so only the
            // single-document inputs are compared there.
            if args.len() == 2 && input.contains("\n---\nb") {
                continue;
            }
            let (out, code) = run_yq_stdin("[.. | [line, column]]", input, args)?;
            assert_eq!(
                (out.as_str(), code),
                (expected, 0),
                "{args:?} over {input:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn eval_all_line_of_a_sequence_item_under_a_header_8505() -> Result<()> {
    let input = "# doc head\na:\n  # h0\n  - x0 # l0\n  # f0\n\n  # h1\n  - x1 # l1\n";
    let (out, code) = run_yq_stdin(".a | .[] | line", input, &["--eval-all"])?;
    assert_eq!((out.as_str(), code), ("3\n---\n7\n", 0));
    Ok(())
}
