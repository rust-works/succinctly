//! #9171: a mapping built with a key read from the document, `{(.s): .n}`, keeps that key's
//! quoting and takes the entry's line comment from the value, else from the key node. Outputs are
//! yq v4.53.3's unless a row says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = r#"n: 5 # n
i: 7 # i
w: w
t: !!str 1 # t
s: "q" # s
q: 'sq'
o: "1"
u: v # u
p: 5
b: |-
  x
x: &x 9
m: {x: 1}
h: !!str hi # h
k: &k kk # k
"#;

fn check(input: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "`{filter}`");
    }
    Ok(())
}

#[test]
fn test_computed_key_keeps_quoting_and_line_comment_9171() -> Result<()> {
    check(
        DOC,
        &[
            ("{(.w): .n}", "w: 5 # n\n"),
            ("{(.u): .n}", "v: 5 # n\n"),
            ("{(.u): .p}", "v: 5 # u\n"),
            ("({(.u): .p})", "v: 5 # u\n"),
            ("{.s: .p}", "\"q\": 5 # s\n"),
            ("{(.s): .t}", "\"q\": !!str 1 # t\n"),
            ("{(.q): .s}", "'sq': \"q\" # s\n"),
            ("{(.o): .p}", "\"1\": 5\n"),
            (r#"{"a": .p, (.u): .n}"#, "a: 5\nv: 5 # n\n"),
        ],
    )
}

/// Shapes left to the evaluator's own result, which keeps the value's presentation but not the
/// key's (yq differs on some of them: see `docs/compliance/yq/limitations.md`).
#[test]
fn test_computed_key_shapes_left_as_they_were_9171() -> Result<()> {
    check(
        DOC,
        &[
            // A key that is not a string or is a block scalar stays plain; tagged and anchored
            // string keys keep their tag/anchor/comment (#9171).
            ("{(.i): .n}", "7: 5 # n\n"),
            ("{(.h): .n}", "!!str hi: 5 # n\n"),
            ("{(.k): .p}", "&k kk: 5 # k\n"),
            ("{(.b): .n}", "x: 5 # n\n"),
            // A value that is anchored, a collection or absent.
            ("{(.w): .x}", "w: &x 9\n"),
            ("{(.w): .m}", "w: {x: 1}\n"),
            ("{(.w): .zz}", "w: null\n"),
            // A repeated key.
            (r#"{(.w): .n, "w": .p}"#, "w: 5\n"),
        ],
    )?;
    // yq prints `# hh` above the entry here.
    check("- a\n# hh\n- k\n- 2\n", &[("{(.[1]): .[2]}", "k: 2\n")])
}

/// A plain key node stays plain, whatever type go-yaml would read its text as.
#[test]
fn test_computed_key_from_a_plain_node_stays_plain_9171() -> Result<()> {
    check(
        "s: 2020-01-01 # s\nn: 5\n",
        &[("{(.s): .n}", "2020-01-01: 5 # s\n")],
    )?;
    check("s: 0b11 # s\nn: 5\n", &[("{(.s): .n}", "0b11: 5 # s\n")])
}

#[test]
fn test_computed_key_json_output_is_unchanged_9171() -> Result<()> {
    let (stdout, code) = run_yq_stdin("{(.s): .n}", DOC, &["-o", "json", "-I0"])?;
    assert_eq!((stdout.as_str(), code), ("{\"q\":5}\n", 0));
    Ok(())
}
