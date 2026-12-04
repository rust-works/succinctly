//! #8221: a recursive call inside a builtin's argument or an interpolation runs a leaf per node on
//! the call machine, and the leaves of a few cheap shapes (`ltrimstr($v)`, `rtrimstr($v)`,
//! `"a\($v)b"`, `.[a:b]`) answer without the interpreter. Every expected answer was captured from
//! `/usr/bin/jq` 1.7.1: what the shapes do not answer (a value of another kind, an error) is the
//! interpreter's, so the answers are unchanged.

use anyhow::Result;

use crate::run_jq_full;

/// The ladder of the issue: two recursive calls per level, each inside an interpolation inside
/// `ltrimstr`'s argument, and a slice after them.
#[test]
fn test_recursive_call_in_a_builtin_argument_answers_as_jq_8221() -> Result<()> {
    let program = r#"def t($n): if $n <= 0 then "a" else "aa" | ltrimstr("\(t($n-1))") + ltrimstr("\(t($n-1))") | .[0:1] end; 0 | t(10)"#;
    let (stdout, _, code) = run_jq_full(&["-n", "-c", program], None)?;
    assert_eq!(code, 0);
    assert_eq!(stdout, "\"a\"\n");
    Ok(())
}

/// Each shape over values of every kind, a hit, a miss and a value that is no string.
#[test]
fn test_cheap_leaf_shapes_answer_as_jq_8221() -> Result<()> {
    let r = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    let rows: [(&str, &str); 5] = [
        (
            r#""abc" as $a | "ab" as $p | "bc" as $s | r(1) | ($a | ltrimstr($p)), ($a | rtrimstr($s)), ($a | ltrimstr($s)), ($a | ltrimstr($a)), ($a | ltrimstr(""))"#,
            "\"c\"\n\"a\"\n\"abc\"\n\"\"\n\"abc\"\n",
        ),
        (
            r#"1 as $n | "abc" as $a | r(1) | ($a | ltrimstr($n)), ($n | ltrimstr($a)), ($n | rtrimstr($n)), (null | ltrimstr($a))"#,
            "\"abc\"\n1\n1\nnull\n",
        ),
        (
            r#"1.5 as $a | null as $b | [1,2] as $c | {"k":"v"} as $d | "é" as $e | r(1) | "<\($a)|\($b)|\($c)|\($d)|\($e)>""#,
            "\"<1.5|null|[1,2]|{\\\"k\\\":\\\"v\\\"}|é>\"\n",
        ),
        (
            r#""héllo日本語" as $a | [1,2,3,4,5] as $b | null as $c | r(1) | ($a | .[1:3], .[-2:], .[2:1], .[-100:2]), ($b | .[1:3], .[-100:100]), ($c | .[1:2])"#,
            "\"él\"\n\"本語\"\n\"\"\n\"hé\"\n[2,3]\n[1,2,3,4,5]\nnull\n",
        ),
        (
            r#""a" as $a | r(1) | "<\($a)>" | .[1:3], .[1.5:2]"#,
            "\"a>\"\n\"a\"\n",
        ),
    ];
    for (body, want) in rows {
        let program = format!("{r}{body}");
        let (stdout, _, code) = run_jq_full(&["-n", "-c", &program], None)?;
        assert_eq!(code, 0, "{body}");
        assert_eq!(stdout, want, "{body}");
    }
    Ok(())
}

/// A slice of a number or an object is the interpreter's error, not the shape's.
#[test]
fn test_slice_of_a_non_sliceable_value_errors_as_jq_8221() -> Result<()> {
    let r = "def r($n): if $n <= 0 then . else r($n - 1) end; ";
    for (value, message) in [
        ("1", "Cannot index number with object"),
        (r#"{"a":1}"#, "Cannot index object with object"),
    ] {
        let program = format!("{r}{value} as $a | r(1) | $a | .[1:2]");
        let (stdout, stderr, code) = run_jq_full(&["-n", "-c", &program], None)?;
        assert_eq!(code, 5, "{value}");
        assert_eq!(stdout, "", "{value}");
        assert!(stderr.contains(message), "{value}: {stderr}");
    }
    Ok(())
}
