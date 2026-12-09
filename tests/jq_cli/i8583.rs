//! #8583: a document's `transpose` reads its text straight into the columns with a binding in
//! scope too, wherever the evaluator's own one-pass read of its input would run: the binding holds
//! a sibling (`.b`) or a row inside the array (`.a[0]`). Where the binding holds the array itself
//! (`.a`) the read stands aside and the bridge shares the bound value. Every answer and error is
//! unchanged. Each row runs over standard input and from a file, as written (the shipped route)
//! and under a recursive `def` (the call machine). Every expected answer was captured from
//! `/usr/bin/jq` (1.7.1, macOS arm64) with `-c`; an error row checks its message.

use anyhow::Result;

use crate::run_jq_full;

/// A recursive `def` that routes the program to the call machine without running.
const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(program, input, stdout, stderr fragment, exit status)`.
const ROWS: &[(&str, &str, &str, &str, i32)] = &[
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1,2],[3,4]]}"#,
        "[[1,3],[2,4]]\n[1]\n",
        "",
        0,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1,2],[3,4]]}"#,
        "[[1,3],[2,4]]\n[1,2]\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[1,2],[3,4]]}"#,
        "[[1,3],[2,4]]\n2\n",
        "",
        0,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[[1,2],[3,4]]}"#,
        "[[1,3],[2,4]]\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1],[2,3],[]]}"#,
        "[[1,2,null],[null,3,null]]\n[1]\n",
        "",
        0,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1],[2,3],[]]}"#,
        "[[1,2,null],[null,3,null]]\n[1]\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[1],[2,3],[]]}"#,
        "[[1,2,null],[null,3,null]]\n3\n",
        "",
        0,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[[1],[2,3],[]]}"#,
        "[[1,2,null],[null,3,null]]\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[null,[1,2],null]}"#,
        "[[null,1,null],[null,2,null]]\n[1]\n",
        "",
        0,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[null,[1,2],null]}"#,
        "[[null,1,null],[null,2,null]]\nnull\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[null,[1,2],null]}"#,
        "[[null,1,null],[null,2,null]]\n3\n",
        "",
        0,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[null,[1,2],null]}"#,
        "[[null,1,null],[null,2,null]]\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[],null]}"#,
        "[]\n[1]\n",
        "",
        0,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[],null]}"#,
        "[]\n[]\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[],null]}"#,
        "[]\n2\n",
        "",
        0,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[[],null]}"#,
        "[]\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[]}"#,
        "[]\n[1]\n",
        "",
        0,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[]}"#,
        "[]\nnull\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[]}"#,
        "[]\n0\n",
        "",
        0,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[]}"#,
        "[]\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1.000,1e1000,100000000000000000001,-0]]}"#,
        "[[1.000],[1E+1000],[100000000000000000001],[-0]]\n[1]\n",
        "",
        0,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1.000,1e1000,100000000000000000001,-0]]}"#,
        "[[1.000],[1E+1000],[100000000000000000001],[-0]]\n[1.000,1E+1000,100000000000000000001,-0]\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[1.000,1e1000,100000000000000000001,-0]]}"#,
        "[[1.000],[1E+1000],[100000000000000000001],[-0]]\n1\n",
        "",
        0,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[[1.000,1e1000,100000000000000000001,-0]]}"#,
        "[[1.000],[1E+1000],[100000000000000000001],[-0]]\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[{"a":1,"a":2}],[3]]}"#,
        "[[{\"a\":2},3]]\n[1]\n",
        "",
        0,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[{"a":1,"a":2}],[3]]}"#,
        "[[{\"a\":2},3]]\n[{\"a\":2}]\n",
        "",
        0,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[{"a":1,"a":2}],[3]]}"#,
        "[[{\"a\":2},3]]\n2\n",
        "",
        0,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[[{"a":1,"a":2}],[3]]}"#,
        "[[{\"a\":2},3]]\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1,2],"ab"]}"#,
        "",
        "Cannot index string with number",
        5,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1,2],"ab"]}"#,
        "",
        "Cannot index string with number",
        5,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[1,2],"ab"]}"#,
        "",
        "Cannot index string with number",
        5,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[[1,2],"ab"]}"#,
        "\"Cannot index string with number\"\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[true]}"#,
        "",
        "boolean (true) has no length",
        5,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[true]}"#,
        "",
        "boolean (true) has no length",
        5,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[true]}"#,
        "",
        "boolean (true) has no length",
        5,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[true]}"#,
        "\"boolean (true) has no length\"\n[1]\n",
        "",
        0,
    ),
    (
        ".b as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1],{"a":1}]}"#,
        "",
        "Cannot index object with number",
        5,
    ),
    (
        ".a[0] as $x | (.a | transpose), $x",
        r#"{"b":[1],"a":[[1],{"a":1}]}"#,
        "",
        "Cannot index object with number",
        5,
    ),
    (
        ".a as $x | (.a | transpose), ($x | length)",
        r#"{"b":[1],"a":[[1],{"a":1}]}"#,
        "",
        "Cannot index object with number",
        5,
    ),
    (
        ".b as $x | try (.a | transpose) catch ., $x",
        r#"{"b":[1],"a":[[1],{"a":1}]}"#,
        "\"Cannot index object with number\"\n[1]\n",
        "",
        0,
    ),
];

#[test]
fn transpose_with_a_binding_in_scope_answers_as_jq_does_8583() -> Result<()> {
    let dir = tempfile::TempDir::new()?;
    let path = dir.path().join("in.json");
    for &(program, input, stdout, fragment, code) in ROWS {
        std::fs::write(&path, input)?;
        let file = path.to_string_lossy().into_owned();
        let machine = format!("{DEF}{program}");
        for (args, stdin) in [
            (vec!["-c", program], Some(input)),
            (vec!["-c", program, file.as_str()], None),
            (vec!["-c", machine.as_str()], Some(input)),
            (vec!["-c", machine.as_str(), file.as_str()], None),
        ] {
            let (out, err, exit) = run_jq_full(&args, stdin)?;
            assert_eq!(
                (out.as_str(), exit),
                (stdout, code),
                "{args:?} over {input}: {err}"
            );
            assert!(err.contains(fragment), "{args:?} over {input}: {err}");
        }
    }
    Ok(())
}

#[test]
fn malformed_rows_with_a_binding_in_scope_are_refused_as_jq_refuses_them_8583() -> Result<()> {
    // The whole text is checked before any row is read (#2262), with a binding in scope too.
    let input = r#"{"b":[1],"a":[[1,2],[3,,4]]}"#;
    for program in [
        ".b as $x | (.a | transpose), $x",
        ".a[0] as $x | (.a | transpose), $x",
    ] {
        let (out, err, exit) = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!((out.as_str(), exit), ("", 5), "{program}: {err}");
        assert!(
            err.contains("Expected value before ',' at line 1, column 24"),
            "{program}: {err}"
        );
    }
    Ok(())
}
