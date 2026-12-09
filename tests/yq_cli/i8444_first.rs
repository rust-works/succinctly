//! #8444 (part E): a bare `first` with an operand before it, in yq mode. yq's `first` takes one
//! argument (`firstOpType`, `operation.go`, v4.53.3), and its tree builder (`createExpressionTree`,
//! `expression_parser.go`) lets it take none only when its postfix stack is empty, at the head of
//! the expression. Anywhere else `first` pops the operand before it, as a `-` with no left operand
//! does (#8048), so the operator that owned that operand is left one argument short: `.a | first`
//! is `'|' expects 2 args but there is 1`, exit 1. `succinctly yq` read it as jq's `first`. The
//! operator named is the one #8048 names for a `-`, and `ireduce` now names itself for both.
//! `--jq-extensions` does not change it, and `succinctly jq` keeps jq's `first`. Every row is a live
//! yq v4.53.3 capture.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_from_file, run_yq_stdin_with_stderr};

/// The document the refusals run over (a parse error, so it is never read).
const DOC: &str = "a: [1, 2]\nb: {x: 1}\n";

/// The document the accepted filters run over: a sequence, where yq's `first` is element 0.
const SEQ: &str = "- [1, 2]\n- [3, 4]\n";

/// The filters yq refuses, with the operator its message names.
const REFUSED: &[(&str, &str)] = &[
    (".a | first", "|"),
    (".[] | first", "|"),
    (".a[] | first", "|"),
    (".. | first", "|"),
    ("1 | first", "|"),
    ("$x | first", "|"),
    ("\"x\" | first", "|"),
    ("(.a | first)", "|"),
    (".a | (first)", "|"),
    (".a | [first]", "|"),
    (".a | select(first)", "|"),
    (".a | map(first)", "|"),
    (".a | first | length", "|"),
    (".a | first(.) | first", "|"),
    ("first | first", "|"),
    ("length | first", "|"),
    (".a | to_entries | first", "|"),
    (".a as $x | first", "|"),
    (".a | {\"k\": first}", "|"),
    (".a | with(first; .)", "|"),
    (".a | del(first)", "|"),
    ("del(.a | first)", "|"),
    ("(.a | first) = 9", "|"),
    (".a | first = 9", "|"),
    (".a, first", ","),
    ("1, (.a | first)", ","),
    ("(1), first", ","),
    ("[1, (.a | first)]", ","),
    ("first | .a, first", ","),
    (".a | 1, first", ","),
    ("{\"k\": 1, \"j\": first}", ","),
    ("{\"k\": first, \"j\": 1}", ":"),
    ("with(.a; first)", ";"),
    (".a + first", "+"),
    (".a - first", "-"),
    (".a * first", "*"),
    (".a / first", "/"),
    (".a % first", "%"),
    (".a // first", "//"),
    (".a == first", "=="),
    (".a != first", "!="),
    (".a < first", "<"),
    (".a >= first", ">="),
    (".a and first", "and"),
    (".a or first", "or"),
    (".a |= first", "|="),
    (".a = first", "="),
    (".a += first", "+="),
    (".a -= first", "-="),
    (".a *= first", "*="),
    (".a *=+ first", "*=+"),
    (".a *+ first", "*+"),
    (".[first]", "TRAVERSE_ARRAY"),
    (".a[first]", ""),
    (".a.[first]", "."),
    ("$x.[first]", "."),
    (".a[0].[first]", "."),
    (".[] as $x ireduce (0; first)", "ireduce"),
    (".[] as $x ireduce (first; 0)", "ireduce"),
    (".[] as $x ireduce (0; . | first)", "ireduce"),
    (".[] as $x ireduce (0; . + first)", "ireduce"),
    (".[] as $x ireduce (0, first; .)", "ireduce"),
    (".a | .[] as $x ireduce (0; first)", "|"),
    (".[] as $x ireduce (0; -$x)", "ireduce"),
    (".[] as $x ireduce (-$x; 0)", "ireduce"),
    (".[] as $x ireduce (0; . + -$x)", "ireduce"),
    (".[] as $x ireduce (0; . | -$x)", "ireduce"),
    // The `;` is the token before `first` however a comment stands between them; yq names it for
    // a `-` too, where #8048 named `-` itself.
    ("with(.a; # c\nfirst)", ";"),
    ("with(.a; # c;\nfirst)", ";"),
    ("with(.a; # c\n-.b)", ";"),
];

/// The filters yq takes, with nothing before the bare `first`, and what they print (`-o=json -I=0`).
const ACCEPTED: &[(&str, &str)] = &[
    ("first", "[1,2]\n"),
    ("(first)", "[1,2]\n"),
    ("[first]", "[[1,2]]\n"),
    ("select(first)", "[[1,2],[3,4]]\n"),
    ("map(first)", "[1,3]\n"),
    ("first | .", "[1,2]\n"),
    ("first | length", "2\n"),
    ("first, 1", "[1,2]\n1\n"),
    ("first // 1", "[1,2]\n"),
    ("first as $x | $x", "[1,2]\n"),
    ("first = 9", "[9,[3,4]]\n"),
    ("first |= 5", "[5,[3,4]]\n"),
    ("first += [9]", "[[1,2,9],[3,4]]\n"),
    ("del(first)", "[[3,4]]\n"),
    ("with(first; . = 9)", "[9,[3,4]]\n"),
    (".[0] | first(.)", "1\n"),
    (".[0] | \"\\(first)\"", "\"1\"\n"),
    (".[0] | eval(\"first\")", "1\n"),
    ("[.[] | first(. > 1)]", "[2,3]\n"),
    // A `;` inside a comment is no `;` token, so nothing stands before `first`.
    ("# a;\nfirst", "[1,2]\n"),
    ("[ # c;\nfirst]", "[[1,2]]\n"),
    ("select( # x;\nfirst)", "[[1,2],[3,4]]\n"),
    ("map(#x;\nfirst)", "[1,3]\n"),
];

#[test]
fn a_bare_first_after_an_operand_is_refused_8444() -> Result<()> {
    for &(filter, op) in REFUSED {
        let want = format!("'{op}' expects 2 args but there is 1");
        for extensions in [false, true] {
            let mut args = vec!["-o=json", "-I=0"];
            if extensions {
                args.push("--jq-extensions");
            }
            args.push("--");
            let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &args)?;
            assert_eq!((out.as_str(), code), ("", 1), "{filter:?} {args:?}: {err}");
            assert!(
                err.contains(&want),
                "{filter:?} {args:?}: want {want:?}, got {err}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_bare_first_with_nothing_before_it_is_yqs_path_step_8444() -> Result<()> {
    for &(filter, want) in ACCEPTED {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, SEQ, &["-o=json", "-I=0", "--"])?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter:?}"
        );
    }
    Ok(())
}

/// jq mode is a different reference: `.[] | first` is each element's first item.
#[test]
fn jq_mode_keeps_first_after_a_pipe_8444() -> Result<()> {
    let (out, err, code) = run_jq_stdin_with_stderr(".[] | first", "[[1,2],[3,4]]", &["-c"])?;
    assert_eq!((out.as_str(), err.as_str(), code), ("1\n3\n", "", 0));
    Ok(())
}

/// A `--from-file` script whose comment ends in `;` reads `first` at the head, as yq does.
#[test]
fn a_comment_ending_in_a_semicolon_is_no_owner_in_a_script_8444() -> Result<()> {
    let mut script = NamedTempFile::new()?;
    write!(script, "# take the first one;\nfirst\n")?;
    let mut doc = NamedTempFile::new()?;
    write!(doc, "{SEQ}")?;
    let (out, code) = run_yq_from_file(
        &script.path().to_string_lossy(),
        &[&doc.path().to_string_lossy()],
        &["-o=json", "-I=0"],
    )?;
    assert_eq!((out.as_str(), code), ("[1,2]\n", 0));
    Ok(())
}

/// Under `--jq-extensions`, a jq-only syntax form yq's lexer rejects (`reduce`, `foreach`, `limit`,
/// `until`, `while`, `try`, `def`, `label`, `if`) has no yq tree, so it starts with no owner and a
/// bare `first` in it is accepted, and reads as yq's operator since #8464 (`null | first` is empty,
/// not jq's `null`). An operator inside it still claims
/// as usual, a jq-only builtin's argument (`isempty(first)`) carries the owner as any function
/// argument does in yq, and a yq operator in front of `first` is still refused: the flag does not
/// bring back jq's `X | first`.
#[test]
fn jq_only_constructs_take_yqs_first_under_jq_extensions_8444() -> Result<()> {
    let args = ["-o=json", "-I=0", "--jq-extensions", "--"];
    for (filter, want) in [
        // `first` on a `null` is empty in yq mode whatever the construct around it (#8464: the
        // mode decides), where jq's `null | first` is `null`.
        ("reduce .[] as $x (null; first)", ""),
        ("foreach .[] as $x (0; $x; first)", "1\n3\n"),
        ("[limit(1; first)]", "[[1,2]]\n"),
        (".[] | try first", "1\n3\n"),
        (".[] | try first catch first", "1\n3\n"),
        (".[] | until(true; first)", "[1,2]\n[3,4]\n"),
        (".[] | [while(length > 1; first)]", "[[1,2]]\n[[3,4]]\n"),
        (".[] | def f: first; f", "1\n3\n"),
        (".[] | def f: .; first", "1\n3\n"),
        (".[] | label $out | first", "1\n3\n"),
        (".[0] | reduce .[] as $x (first; .)", "1\n"),
        (".[] | if . then first else 0 end", "1\n3\n"),
        (".[] | if first then 1 else 0 end", "1\n1\n"),
        (
            ".[] | if false then 0 elif . then first else 0 end",
            "1\n3\n",
        ),
        (".[] | if false then 0 else first end", "1\n3\n"),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, SEQ, &args)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (want, "", 0),
            "{filter:?}"
        );
    }
    for (filter, op) in [
        ("last | first", "|"),
        ("[paths] | first", "|"),
        ("range(2) as $i | first", "|"),
        ("reduce .[] as $x (0; . | first)", "|"),
        ("[limit(1; . | first)]", "|"),
        (".[] | if . then . | first else 0 end", "|"),
        (".[] | isempty(first)", "|"),
        (".[] | getpath([first])", "|"),
    ] {
        let want = format!("'{op}' expects 2 args but there is 1");
        let (out, err, code) = run_yq_stdin_with_stderr(filter, SEQ, &args)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter:?}: {err}");
        assert!(err.contains(&want), "{filter:?}: want {want:?}, got {err}");
    }
    Ok(())
}
