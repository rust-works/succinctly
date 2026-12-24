//! #3563 part 2: yq reads a mapping or sequence tagged `!!null` as a null (`a: !!null {b: 1}`
//! has length 0 and no member `b`), dropping its content, except on a document's root, which
//! keeps it and is only falsy.
//!
//! Every expected output is captured from yq v4.53.3 (`-o=json -I=0`, stdout only).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: !!null {b: 1}\ns: !!null [1, 2]\ne: !!null {}\nl: [!!null {b: 1}, {b: 2}]\n";

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, *want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_3563_null_tagged_container_reads_as_null() -> Result<()> {
    check(
        DOC,
        &[
            ("[(.a | length), (.s | length), (.e | length)]", "[0,0,0]\n"),
            (
                r#"[(.a | has("b")), (.a | .b), (.s | .[0]), (.a.b)]"#,
                "[false,null,null,null]\n",
            ),
            (r#".a | .["b", "c"]"#, "null\nnull\n"),
            (".s | .[0, 1]", "null\nnull\n"),
            (r#""b" as $k | .a | .[$k]"#, "null\n"),
            ("[.a | .[]] + [.s | .[]]", "[]\n"),
            (".a | .[]", ""),
            (".a | map(.)", "[]\n"),
            (".a | to_entries", ""),
            (".a | .[0:1]", "[]\n"),
        ],
    )
}

/// A slice of such a sequence has no elements, whatever its bounds or the reads after it.
#[test]
fn test_3563_null_tagged_sequence_slices_to_nothing() -> Result<()> {
    check(
        DOC,
        &[
            ("[.s[0:1], (.s | .[0:1])]", "[[],[]]\n"),
            (".s[0:1] | length", "0\n"),
            (".s[0:1] | .[0]", "null\n"),
            (".s[0:1][0]", "null\n"),
            (".s[0:1][]", ""),
            (".s[1:][0:1]", "[]\n"),
            ("2 as $n | .s | .[0:$n]", "[]\n"),
            ("2 as $n | .s[0:$n]", "[]\n"),
            ("2 as $n | .s[0:$n] | length", "0\n"),
        ],
    )
}

/// `//`, `select` and `not` read the node as falsy.
#[test]
fn test_3563_null_tagged_container_is_falsy() -> Result<()> {
    check(
        DOC,
        &[
            ("[.a // 5, .s // 5, .e // 5]", "[5,5,5]\n"),
            (".a | not", "true\n"),
            ("[.l[] | select(.)]", "[{\"b\":2}]\n"),
        ],
    )
}

/// Each element of a sequence is judged by its own tag.
#[test]
fn test_3563_null_tagged_container_as_an_element() -> Result<()> {
    check(
        DOC,
        &[
            (".l | map(.b)", "[null,2]\n"),
            (".l | map(length)", "[0,1]\n"),
        ],
    )
}

/// An alias to such a node reads the same way.
#[test]
fn test_3563_alias_to_a_null_tagged_container() -> Result<()> {
    check(
        "x: &x !!null {b: 1}\na: *x\n",
        &[(
            r#"[(.a | length), (.a | has("b")), (.a | .b)]"#,
            "[0,false,null]\n",
        )],
    )
}

/// A document's root keeps its content; only its truth value follows the tag.
#[test]
fn test_3563_null_tagged_root_keeps_its_content() -> Result<()> {
    check(
        "!!null {a: 1}\n",
        &[
            (".a", "1\n"),
            ("length", "1\n"),
            (r#"has("a")"#, "true\n"),
            (". // 5", "5\n"),
        ],
    )
}

/// A negative index on the null is out of range, as it is on `null` (#4275).
#[test]
fn test_3563_negative_index_on_a_null_tagged_container() -> Result<()> {
    for filter in [".a | .[-1]", ".a | .[-1, 0]"] {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!(code, 1, "{filter}");
        assert!(
            stderr.contains("index [-1] out of range, array size is 0"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
