//! #3563: a write through a mapping or sequence tagged `!!null` starts from the null yq reads it
//! as (`.a.c = 2` over `a: !!null {b: 1}` gives `a: {c: 2}`).
//!
//! Every expected output is captured from yq v4.53.3, except in the tests that say otherwise.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const MAP: &str = "a: !!null {b: 1, d: 2}\nz: 9\n";
const TWO: &str = "a: !!null {b: 1}\nq: {c: 3}\n";
const ITEMS: &str = "l: [!!null {b: 1}, {b: 2}]\n";

fn check(rows: &[(&str, &str, &str)], args: &[&str]) -> Result<()> {
    for (input, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(code, 0, "{filter} over {input}");
        assert_eq!(out, *want, "{filter} over {input}");
    }
    Ok(())
}

#[test]
fn test_3563_a_write_below_a_null_tagged_container() -> Result<()> {
    check(
        &[
            (MAP, ".a.c = 2", "{\"a\":{\"c\":2},\"z\":9}\n"),
            (MAP, ".a.b += 1", "{\"a\":{\"b\":1},\"z\":9}\n"),
            (MAP, ".a[0] = 4", "{\"a\":[4],\"z\":9}\n"),
            (MAP, ".a.c = (.a | length)", "{\"a\":{\"c\":1},\"z\":9}\n"),
            (MAP, ".a | .c = 2", "{\"c\":2}\n"),
            // These read the container itself.
            (MAP, ".a += {\"q\": 1}", "{\"a\":{\"q\":1},\"z\":9}\n"),
            (MAP, ".a |= {\"q\": 1}", "{\"a\":{\"q\":1},\"z\":9}\n"),
            (MAP, "with(.a; .c = 2)", "{\"a\":{\"c\":2},\"z\":9}\n"),
            (ITEMS, ".l[].b = 7", "{\"l\":[{\"b\":7},{\"b\":7}]}\n"),
            (ITEMS, ".l[-2].c = 7", "{\"l\":[{\"c\":7},{\"b\":2}]}\n"),
            (TWO, "(.a, .q).c = 1", "{\"a\":{\"c\":1},\"q\":{\"c\":1}}\n"),
            (TWO, ".[].c = 1", "{\"a\":{\"c\":1},\"q\":{\"c\":1}}\n"),
        ],
        &["-o=json", "-I=0"],
    )
}

/// Deleting below the null leaves it, printed as yq prints it.
#[test]
fn test_3563_a_delete_below_a_null_tagged_container() -> Result<()> {
    check(
        &[
            (MAP, "del(.a.b)", "a: !!null\nz: 9\n"),
            (MAP, "del(.a[])", "a: []\nz: 9\n"),
            (ITEMS, "del(.l[0].b)", "l: [!!null '', {b: 2}]\n"),
        ],
        &[],
    )
}

/// The whole container is cut out of the text, whatever its shape.
#[test]
fn test_3563_every_shape_of_container_is_cut() -> Result<()> {
    for container in [
        "\n  b: 1 # hi\n  # c2\n\n  d: {e: 1}\n  # f",
        "\n- 1\n# f\n\n- 2 # l",
        "\n  - |\n    x\n  -",
        " {b: {c: []}, d: [1, {e: \"}\"}]}",
        " [1, # ]\n  2]",
    ] {
        let input = format!("# top\na: !!null{container}\n# hz\nz: 0x1f # c\n");
        let (out, code) = run_yq_stdin(".a.c = 2", &input, &[])?;
        let want = "# top\na:\n  c: 2\n# hz\nz: 0x1f # c\n";
        assert_eq!((out.as_str(), code), (want, 0), "{input}");
    }
    Ok(())
}

/// The rest of the text is not touched: comments, anchors and the other documents stay.
#[test]
fn test_3563_the_rest_of_the_document_is_kept() -> Result<()> {
    for (rest, want) in [
        ("---\na: !!null [1]\nq: 1\n", "---\na:\n  c: 2\nq: 1\n"),
        (
            "p:\n  k: 1\n  # f1\n\n  # f2\n",
            "p:\n  k: 1\n  # f1\n# f2\n",
        ),
        ("x: &x # c1\ny: &y # c2\n", "x: &x\ny: &y # c1\n"),
    ] {
        let input = format!("a: !!null {{b: 1}}\n{rest}");
        let (out, code) = run_yq_stdin(".a.c = 2", &input, &[])?;
        assert_eq!((out, code), (format!("a:\n  c: 2\n{want}"), 0), "{input}");
    }
    // yq writes this mapping as `{` / `# todo` / `}`; here it is as with a plain null for `a`.
    let run = |a| run_yq_stdin(".a.c = 2", &format!("a: {a}\nq:\n  # todo\n  {{}}\n"), &[]);
    let cut = run("!!null {b: 1}")?;
    assert!(cut.0.contains("# todo"), "{}", cut.0);
    assert_eq!(cut, run("null")?);
    let anchored = "a: !!null\n  &x\n  b: 1\nw: &w 1\ny: *w\n";
    let item = "- !!null\n  b: 1\n- 2\n";
    check(
        &[
            (anchored, ".a.c = 2", "a: &x\n  c: 2\nw: &w 1\ny: *w\n"),
            (item, ".[0].c = 2", "- c: 2\n- 2\n"),
        ],
        &[],
    )
}

/// Not yq's answer: it drops the content of every such container as it reads the document. Here one
/// the program does not write through keeps it, and so does any under a program that asks for a
/// line number, with a comment between its tag and its anchor, or that an alias names.
#[test]
fn test_3563_other_null_tagged_containers_keep_their_content() -> Result<()> {
    check(
        &[
            (MAP, ".z = 1", "a: !!null {b: 1, d: 2}\nz: 1\n"),
            (
                "a: !!null {}\nq: !!null [2]\n",
                ".a.c = 2|.q",
                "!!null [2]\n",
            ),
            (MAP, ".a.c = (.z | line | . * 0) | .a.b", "1\n"),
            ("a: !!null # t\n  &x {b: 1}\n", ".a.c = 2 | .a.b", "1\n"),
            ("a: &x !!null {b: 1}\ny: *x\n", ".a.c = 2 | .a.b", "1\n"),
            ("!!null {b: 1}\n", ".c = 2", "!!null {b: 1, c: 2}\n"),
        ],
        &[],
    )
}

#[test]
fn test_3563_errors_name_the_null() -> Result<()> {
    let keys = "cannot get keys of !!null, keys only works for maps and arrays";
    let range = "index [-1] out of range, array size is 0";
    for (filter, want) in [(".a | keys", keys), (".a[-1] = 5", range)] {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, MAP, &[])?;
        assert_eq!(code, 1, "{filter}");
        assert!(stderr.contains(want), "{filter}: {stderr}");
    }
    Ok(())
}
