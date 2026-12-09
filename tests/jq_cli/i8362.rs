//! #8362: `transpose` of a document array of plain rows is read from the array's text straight into
//! its columns, where it materialized the rows, wrote them out and indexed them again, and copied
//! every cell. What it answers, and every error, is unchanged: the read declines wherever the old
//! route could raise (a row that is not an array or `null`, an object input, text that is not
//! plain JSON). Each row runs as written (the shipped route) and under a recursive `def` (the call
//! machine, which runs the shipped evaluator over the node), over standard input and a file, at
//! the root and at a nested node. Every expected answer was captured from `/usr/bin/jq` (1.7.1,
//! macOS arm64) with `-c`.

use anyhow::Result;

use crate::run_jq_full;

const DEF: &str = "def d($n): if $n <= 0 then . else d($n - 1) end; ";

/// `(input, program output, exit status, stderr fragment)`, for `transpose` and `try transpose
/// catch .` (whose output is the error message as a string, or the same answer).
const CASES: &[(&str, &str, i32, &str)] = &[
    ("[[1,2],[3,4]]", "[[1,3],[2,4]]", 0, ""),
    ("[[1],[2,3],[]]", "[[1,2,null],[null,3,null]]", 0, ""),
    ("[null,[1,2],null]", "[[null,1,null],[null,2,null]]", 0, ""),
    ("[[],null]", "[]", 0, ""),
    ("[]", "[]", 0, ""),
    (
        r#" [ [ [1] , {"a":2} ] ,
           [ "x" , 1.5 ] ] "#,
        r#"[[[1],"x"],[{"a":2},1.5]]"#,
        0,
        "",
    ),
    (
        "[[1.000,1e1000,100000000000000000001,-0]]",
        "[[1.000],[1E+1000],[100000000000000000001],[-0]]",
        0,
        "",
    ),
    (r#"[["aé","😀"]]"#, "[[\"a\u{e9}\"],[\"\u{1f600}\"]]", 0, ""),
    (r#"[[{"a":1,"a":2}],[3]]"#, r#"[[{"a":2},3]]"#, 0, ""),
    (r#"{"a":[1,2],"b":[3]}"#, "[[1,3],[2,null]]", 0, ""),
    (r#"[[1,2],"ab"]"#, "", 5, "Cannot index string with number"),
    ("[true]", "", 5, "boolean (true) has no length"),
    (r#"[[1],{"a":1}]"#, "", 5, "Cannot index object with number"),
];

/// Runs `program` over `input` on standard input and from a file, and checks both.
fn check(program: &str, input: &str, want: &str, code: i32, fragment: &str) -> Result<()> {
    let dir = tempfile::TempDir::new()?;
    let path = dir.path().join("in.json");
    std::fs::write(&path, input)?;
    let file = path.to_string_lossy().into_owned();
    for (args, stdin) in [
        (vec!["-c", program], Some(input)),
        (vec!["-c", program, file.as_str()], None),
    ] {
        let (out, err, exit) = run_jq_full(&args, stdin)?;
        let want_out = if want.is_empty() {
            String::new()
        } else {
            format!("{want}\n")
        };
        assert_eq!(
            (out.as_str(), exit),
            (want_out.as_str(), code),
            "{program} over {input:?} ({args:?}): {err}"
        );
        assert!(err.contains(fragment), "{program} over {input:?}: {err}");
    }
    Ok(())
}

#[test]
fn transpose_of_a_document_answers_as_jq_does_8362() -> Result<()> {
    for &(input, want, code, fragment) in CASES {
        let wrapped = format!("{{\"a\":{input}}}");
        for (program, doc) in [
            ("transpose".to_string(), input.to_string()),
            (format!("{DEF}transpose"), input.to_string()),
            (".a | transpose".to_string(), wrapped.clone()),
            (format!("{DEF}.a | transpose"), wrapped),
        ] {
            check(&program, &doc, want, code, fragment)?;
            // A caught error is its message; a value is itself.
            let caught = if code == 0 {
                want.to_string()
            } else {
                format!("{fragment:?}")
            };
            check(&format!("try ({program}) catch ."), &doc, &caught, 0, "")?;
        }
    }
    Ok(())
}

#[test]
fn malformed_rows_are_refused_as_jq_refuses_them_8362() -> Result<()> {
    // jq reads the whole text first; the read into columns never sees a delimiter it would have
    // to judge (#2262).
    for (input, column) in [("[[1,,2]]", 5), ("[[1,2],[3,4],[5,,6]]", 17)] {
        for program in ["transpose".to_string(), format!("{DEF}transpose")] {
            let fragment = format!("Expected value before ',' at line 1, column {column}");
            check(&program, input, "", 5, &fragment)?;
        }
    }
    Ok(())
}
