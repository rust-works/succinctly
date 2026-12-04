//! #7977 step 7: the call machine runs the regex builtins (`test`, `match`, `capture`, `scan`,
//! `splits`, `split/2`, `sub`, `gsub`), where it declined every program holding one: their
//! prelude bodies call `_match_impl`, a C function the machine had no instruction for, and
//! `sub` folds its state with `+=` and `=`, path forms it does not run. Such a program ran on
//! the shipped evaluators, which refuse a deep tree recursion. Expected outputs were captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64) with `-nc`. Each row is checked against the decision log,
//! and on the shipped evaluators (`run_jq_shipped`, the machine off).

use std::path::Path;
use std::process::Command;

use anyhow::Result;

use crate::{run_jq_shipped, spawn_with_signal_retry, succinctly_bin};

const LOG: &str = "SUCCINCTLY_DEBUG_CALL_MACHINE_LOG";

/// `(stdout, stderr, exit, decisions)` of `succinctly jq -nc <filter>`. `decisions` holds the
/// decision log's routing lines.
fn run(filter: &str, dir: &Path) -> Result<(String, String, i32, String)> {
    let log = dir.join("decisions.log");
    let (output, exit) = spawn_with_signal_retry(
        || {
            let _ = std::fs::remove_file(&log);
            let mut command = Command::new(succinctly_bin());
            command
                .args(["jq", "-nc", filter])
                .env("LC_ALL", "C")
                .env(LOG, &log);
            command
        },
        None,
    )?;
    Ok((
        String::from_utf8(output.stdout)?,
        String::from_utf8(output.stderr)?,
        exit,
        std::fs::read_to_string(&log)
            .unwrap_or_default()
            .lines()
            .filter(|line| *line != "compiled")
            .map(|line| format!("{line}\n"))
            .collect(),
    ))
}

/// Each family's tree-recursion rows at D = 16, 65,536 leaves, over a leaf that answers from a
/// filtered generator through a regex builtin (#7787's shape; `splits("x")? // 1` is one of its 19
/// leaves). The shipped evaluators refuse each at their native-stack floor; the machine takes them
/// and answers as jq 1.7.1 does. Before step 7 the machine declined all of them, for their regex
/// builtin, so the default refused too. Each family is written both ways the machine runs a regex
/// builtin: whole, as one native leaf, and through its jq definition, where a call (`k`) in `sub`'s
/// replacement needs the machine. A call in a pattern or flags (`first(null | k)`) the parser binds
/// ahead of the builtin, which then is a native leaf over a variable.
#[test]
fn a_tree_recursion_through_a_regex_builtin_answers_at_depth_16_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for leaf in [
        // `test` and `match`/`capture`.
        r#"("ab" | (test("a", "c") | select(.)) | 1)"#,
        r#"("ab" | (test("a", "c"; first(null | k)) | select(.)) | 1)"#,
        r#"("ab" | match("a", "c") | .length)"#,
        r#"("ab" | capture("(?<x>a)", "(?<x>c)") | 1)"#,
        // `sub` and `gsub`, a named capture in the replacement.
        r#"("ab" | sub("a"; "x", "y") | select(. == "xb") | 1)"#,
        r#"("ab" | sub("a"; ("x", "y") | k) | select(. == "xb") | 1)"#,
        r#"("ab" | gsub("(?<c>[ab])"; .c, "-") | select(. == "ab") | 1)"#,
        // `splits` and `scan`.
        r#"(splits("x")? // 1 | 1)"#,
        r#"(splits("x"; first(null | k))? // 1 | 1)"#,
        r#"("x,y" | splits(",") | select(. == "y") | 1)"#,
        r#"("ab" | scan("a", "c") | 1)"#,
        r#"("ab" | scan("a", "c"; first(null | k)) | 1)"#,
    ] {
        let program = format!(
            "def k: if false then k else . end; \
             def t($n): if $n <= 0 then {leaf} else t($n-1) + t($n-1) end; 0 | t(16)"
        );
        let (out, err, code, decisions) = run(&program, dir.path())?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            ("65536\n", "", 0),
            "{program}"
        );
        assert_eq!(decisions, "taken\n", "{program}");
        let (out, err, code) = run_jq_shipped(&["-nc", &*program], None)?;
        assert_eq!((out.as_str(), code), ("", 5), "shipped: {program}: {err:?}");
        assert!(
            err.ends_with("exceeded maximum recursion depth\n"),
            "shipped: {program}: {err:?}"
        );
    }
    Ok(())
}

/// The regex builtins inside and around a recursive definition: flags, named and unmatched
/// captures, `gsub` with references and a generator replacement, an empty pattern, `first` and
/// `limit` around `scan` and `splits`, a bad pattern, a bad flag, non-string input, a recursive
/// call in a pattern, flags and a replacement, and recursions driven by a regex's answer. The
/// machine takes each, and answers as jq and the shipped evaluators do.
#[test]
fn regex_builtins_inside_and_around_a_recursive_def_answer_as_jq_does_7977() -> Result<()> {
    let dir = tempfile::tempdir()?;
    let rows: &[(&str, &str, &str, i32)] = &[
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "aAbB" | f(2) | [test("a"), test("A"; "i"), test(["b", "gi"])]"#,
            "[true,true,true]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "a1b22c333" | f(2) | [match("\\d+"; "g") | [.offset, .length, .string]]"#,
            "[[1,1,\"1\"],[3,2,\"22\"],[6,3,\"333\"]]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "xyz" | f(1) | capture("(?<a>x)(?<b>q)?")"#,
            "{\"a\":\"x\",\"b\":null}\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "héllo wörld" | f(1) | [match("(?<v>[éö])"; "g") | .captures[0] | [.offset, .name, .string]]"#,
            "[[1,\"v\",\"é\"],[7,\"v\",\"ö\"]]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "abcab" | f(1) | [gsub("(?<x>a)(?<y>b)?"; "<\(.x)\(.y // "-")>")]"#,
            "[\"<ab>c<ab>\"]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "abab" | f(1) | [gsub("b"; "1", "2")]"#,
            "[\"a1a1\",\"a2a2\"]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "aAa" | f(1) | [sub("a"; "x"; "gi"), sub("(?<l>a)"; .l | ascii_upcase)]"#,
            "[\"xxx\",\"AAa\"]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "abc" | f(1) | gsub(""; "-")"#,
            "\"-a-b-c-\"\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "x,y,,z" | f(1) | [splits(","), split(", *"; null)]"#,
            "[\"x\",\"y\",\"\",\"z\",[\"x\",\"y\",\"\",\"z\"]]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "foo bar  baz" | f(1) | [first(splits(" +")), limit(2; scan("\\w+")), first(scan("(a)(r|z)"))]"#,
            "[\"foo\",\"foo\",\"bar\",[\"a\",\"r\"]]\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "abc" | f(1) | try test("[") catch ."#,
            "\"Regex failure: premature end of char-class\"\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "abc" | f(1) | try [splits("(.")] catch ."#,
            "\"Regex failure: end pattern with unmatched parenthesis\"\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "abc" | f(1) | test("b"; "q")"#,
            "",
            "jq: error (at <unknown>): q is not a valid modifier string\n",
            5,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; 123 | f(1) | try test("1") catch ."#,
            "\"number (123) cannot be matched, as it is not a string\"\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; ["a"] | f(1) | try sub("a"; "b") catch ."#,
            "\"array ([\\\"a\\\"]) cannot be matched, as it is not a string\"\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "abc" | f(1) | try test(1) catch ."#,
            "\"number not a string or array\"\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "ab" | f(1) | try sub("(?<x>a)"; 1) catch ."#,
            "\"string (\\\"\\\") and number (1) cannot be added\"\n",
            "",
            0,
        ),
        (
            r#"def f($n): if $n <= 0 then . else f($n - 1) end; "ab" | f(1) | [test(("a", "c"); ("", "x"))]"#,
            "[true,false,true,false]\n",
            "",
            0,
        ),
        (
            r#"def w: if test(",") then sub(","; "") | w else . end; "a,b,c,d" | w"#,
            "\"abcd\"\n",
            "",
            0,
        ),
        (
            r#"def p: if type == "string" then [splits(",")] | if length > 1 then map(p) else .[0] end else . end; "a,b,c" | p"#,
            "[\"a\",\"b\",\"c\"]\n",
            "",
            0,
        ),
        (
            r#"def c($n): if $n <= 0 then . else gsub("(?<d>\\d)"; "\(.d | tonumber + 1)") | c($n - 1) end; "a1b2" | c(3)"#,
            "\"a4b5\"\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; "abc" | sub("(?<x>b)"; .x | r | ascii_upcase)"#,
            "\"aBc\"\n",
            "",
            0,
        ),
        (
            r#"def r: if false then r else . end; "a.b" | [splits("\\." | r)], test("B" | r; "i" | r)"#,
            "[\"a\",\"b\"]\ntrue\n",
            "",
            0,
        ),
        (
            r#"def g($n): if $n <= 0 then "abcab" | [scan("ab"; "g")] else g($n - 1) end; first(g(3)), [limit(1; g(2)[])]"#,
            "[\"ab\",\"ab\"]\n[\"ab\"]\n",
            "",
            0,
        ),
        (
            r#"def h($n): if $n <= 0 then [limit(0; splits("a")), first(scan("z"))] else h($n - 1) end; "aba" | h(2)"#,
            "[]\n",
            "",
            0,
        ),
        (
            r#"def k: if length > 3 then .[:3] | k else ascii_downcase end; "ABCDEF" | k"#,
            "\"abc\"\n",
            "",
            0,
        ),
    ];
    for &(filter, out, err, code) in rows {
        let (got_out, got_err, got_code, decisions) = run(filter, dir.path())?;
        assert_eq!(
            (got_out.as_str(), got_err.as_str(), got_code),
            (out, err, code),
            "{filter}"
        );
        assert_eq!(decisions, "taken\n", "{filter}");
        let (got_out, got_err, got_code) = run_jq_shipped(&["-nc", filter], None)?;
        assert_eq!(
            (got_out.as_str(), got_err.as_str(), got_code),
            (out, err, code),
            "shipped: {filter}"
        );
    }
    Ok(())
}
