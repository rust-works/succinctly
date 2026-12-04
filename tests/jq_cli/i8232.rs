//! #8232: a `def` call in `sub`/`gsub`'s replacement runs through the call machine's own spelling
//! of jq's `sub/3` (`MACHINE_PRELUDE`'s `_sp_sub`), whose per-match work is native: the capture
//! object, the check that every replacement can be added to a string, and the splice that builds
//! the answer. Every row's stdout and exit status were captured from `/usr/bin/jq` (1.7.1, macOS
//! arm64) with `-nc`, and the shipped evaluators answer them alike (`run_jq_shipped`).
//!
//! The rows cover what the splice can get wrong: flags, named captures (a name twice, a group
//! that did not take part), empty matches, multibyte input (offsets count codepoints),
//! replacements that emit several values, none, `null` or a value a string cannot be added to
//! (jq raises that error at the match that holds it, before a later match's replacement runs).

use anyhow::Result;

use crate::{run_jq_full, run_jq_shipped};

/// `(filter, stdout lines, exit status)`: each filter defines `k`, a call, and runs it in `sub`'s
/// replacement, which the machine runs through the definition.
const ROWS: &[(&str, &[&str], i32)] = &[
    (
        r#"def k: if false then k else . end; "abcab" | gsub("(?<x>a)(?<y>b)?"; "<\(.x)\(.y // "-")>" | k)"#,
        &[r#""<ab>c<ab>""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "abab" | [gsub("b"; ("1","2") | k)]"#,
        &[r#"["a1a1","a2a2"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "aAa" | [sub("a"; "x"|k; "gi"), sub("(?<l>a)"; .l | ascii_upcase | k)]"#,
        &[r#"["xxx","AAa"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "abc" | gsub(""; "-"|k)"#,
        &[r#""-a-b-c-""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "héllo wörld ñ" | gsub("(?<c>[éöñ])"; "<" + .c + ">" | k)"#,
        &[r#""h<é>llo w<ö>rld <ñ>""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "日本語のテキスト" | [gsub("(?<c>の)"; "<" + .c + ">" | k), sub("本"; "x"|k)]"#,
        &[r#"["日本語<の>テキスト","日x語のテキスト"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | try sub("(?<x>a)"; 1|k) catch ."#,
        &[r#""string (\"\") and number (1) cannot be added""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | try sub("(?<x>a)|(?<y>b)"; (if .x then 1 else error("boom") end)|k) catch ."#,
        &[r#""string (\"\") and number (1) cannot be added""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | try sub("(?<x>b)|(?<y>a)"; (if .y then ("s","t") else {} end)|k) catch ."#,
        &[r#""sb""#, r#""tb""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "xyz" | sub("q"; "a"|k)"#,
        &[r#""xyz""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "abc" | sub("b"; empty|k)"#,
        &[r#""abc""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "abc" | [sub("b"; (empty,"X")|k)]"#,
        &[r#"["aXc"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "abc" | sub("b"; null|k)"#,
        &[r#""ac""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | sub("(?<x>a)|(?<x>b)"; .x|k)"#,
        &[r#""b""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "b" | sub("(?<x>a)|(?<y>b)"; ((.x // "N") + (.y // "M")) | k)"#,
        &[r#""Nb""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "b" | [gsub("(?<x>a)?b"; .x | k)]"#,
        &[r#"[""]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | gsub("a b"; "Z"|k; "x")"#,
        &[r#""Z""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; try (1 | sub("a"; "b"|k)) catch ."#,
        &[r#""number (1) cannot be matched, as it is not a string""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; try (null | gsub("a"; "b"|k)) catch ."#,
        &[r#""null (null) cannot be matched, as it is not a string""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "aXbXc" | [gsub("X"; ("1"), ("2","3") | k)]"#,
        &[r#"["a1b1c","a2b2c","a3b3c"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | [gsub("(?<a>a)|(?<b>b)"; (if .a then "1","2","3" else "9" end)|k)]"#,
        &[r#"["19","2","3"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "a,b" | first(gsub(","; ("x","y")|k))"#,
        &[r#""axb""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "aaa" | sub("(?<x>a)"; .x | k; "g")"#,
        &[r#""aaa""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; try ("a" | sub("a"; "b"|k; "q")) catch ."#,
        &[r#""q is not a valid modifier string""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; try ("a" | sub("("; "b"|k)) catch ."#,
        &[r#""Regex failure: end pattern with unmatched parenthesis""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "abcabc" | gsub("(?<x>b)"; (.x + "1")|k)"#,
        &[r#""ab1cab1c""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "line1\nline2" | gsub("(?<s>^)"; ">"|k)"#,
        &[r#"">line1\nline2""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "line1\nline2" | gsub("(?<s>$)"; "<"|k)"#,
        &[r#""line1\nline2<""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "aaa" | gsub("a*"; "X"|k)"#,
        &[r#""XX""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "aaa" | gsub("(?<z>a*?)"; "X"|k)"#,
        &[r#""XaXaXaX""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "" | gsub(""; "X"|k)"#,
        &[r#""X""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "" | [gsub("(?<z>)"; ("X","Y")|k)]"#,
        &[r#"["X","Y"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "a-b" | gsub("(?<x>-)"; "\(.x)\(.x)" | k)"#,
        &[r#""a--b""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | sub("(?<x>a)"; ("1", "2") | k) | ., length"#,
        &[r#""1b""#, r"2", r#""2b""#, r"2"],
        0,
    ),
    (
        r#"def k: if false then k else . end; "abc" | [limit(1; gsub("(?<x>[abc])"; ("1","2")|k))]"#,
        &[r#"["111"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | [sub("(?<x>a)"; (., "z") | .x | k)]"#,
        &[],
        5,
    ),
    (
        r#"def k: if false then k else . end; "abab" | gsub("b"; "c"|k) | gsub("a"; "d"|k)"#,
        &[r#""dcdc""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "a.b" | gsub("\\."; "\\"|k)"#,
        &[r#""a\\b""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | gsub("(?<x>a)"; .x|ascii_upcase|k; "g"), sub("B"; "c"|k; "i")"#,
        &[r#""Ab""#, r#""ac""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | sub("b"; "\u0000x"|k)"#,
        &[r#""a\u0000x""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | try sub("a"; [1]|k) catch ."#,
        &[r#""string (\"\") and array ([1]) cannot be added""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | try sub("a"; ("x", null, "y")|k) catch ."#,
        &[r#""xb""#, r#""b""#, r#""yb""#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | [sub("a"; ("x", null, "y")|k)]"#,
        &[r#"["xb","b","yb"]"#],
        0,
    ),
    (
        r#"def k: if false then k else . end; "ab" | try sub("a"; ("x", true)|k) catch ."#,
        &[r#""string (\"\") and boolean (true) cannot be added""#],
        0,
    ),
];

#[test]
fn a_call_in_a_replacement_answers_as_jq_does_8232() -> Result<()> {
    for (filter, want, exit) in ROWS {
        let want: String = want.iter().map(|line| format!("{line}\n")).collect();
        let (stdout, stderr, code) = run_jq_full(&["-nc", filter], None)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want.as_str(), *exit),
            "{filter}: {stderr:?}"
        );
    }
    Ok(())
}

#[test]
fn the_shipped_evaluators_answer_the_same_rows_8232() -> Result<()> {
    for (filter, want, exit) in ROWS {
        let want: String = want.iter().map(|line| format!("{line}\n")).collect();
        let (stdout, stderr, code) = run_jq_shipped(&["-nc", filter], None)?;
        assert_eq!(
            (stdout.as_str(), code),
            (want.as_str(), *exit),
            "{filter}: {stderr:?}"
        );
    }
    Ok(())
}
