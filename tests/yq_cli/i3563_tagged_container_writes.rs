//! #3563: a write through a mapping or sequence tagged `!!null` starts from the null yq reads it
//! as, so the content it hides does not come back (`a: !!null {b: 1}` / `.a.c = 2` gives
//! `a: {c: 2}`).
//!
//! Every expected output is captured from yq v4.53.3, except in the tests that say otherwise.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const MAP: &str = "a: !!null {b: 1, d: 2}\nz: 9\n";
const SEQ: &str = "s: !!null [1, 2]\n";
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
            (MAP, ".a.b |= . + 1", "{\"a\":{\"b\":1},\"z\":9}\n"),
            (MAP, ".a.b += 1", "{\"a\":{\"b\":1},\"z\":9}\n"),
            (MAP, ".a.b.c = 4", "{\"a\":{\"b\":{\"c\":4}},\"z\":9}\n"),
            (MAP, ".a[0] = 4", "{\"a\":[4],\"z\":9}\n"),
            (MAP, ".a[] = 3", "{\"a\":[],\"z\":9}\n"),
            (MAP, "(.a | .c) = 1", "{\"a\":{\"c\":1},\"z\":9}\n"),
            (MAP, ".a.c = (.a | length)", "{\"a\":{\"c\":1},\"z\":9}\n"),
            (MAP, ".a.c = 2 | .z = 1", "{\"a\":{\"c\":2},\"z\":1}\n"),
            (MAP, ".a.c = 2 | .a", "{\"c\":2}\n"),
            (MAP, ".a | .c = 2", "{\"c\":2}\n"),
            (SEQ, ".s[0] = 5", "{\"s\":[5]}\n"),
            (SEQ, ".s[3] = 5", "{\"s\":[null,null,null,5]}\n"),
            (SEQ, ".s.b = 4", "{\"s\":{\"b\":4}}\n"),
            (ITEMS, ".l[].b = 7", "{\"l\":[{\"b\":7},{\"b\":7}]}\n"),
            (ITEMS, ".l[-2].c = 7", "{\"l\":[{\"c\":7},{\"b\":2}]}\n"),
            (
                "a: !!null {b: 1}\ns: !!null [1]\n",
                "(.a, .s).c = 1",
                "{\"a\":{\"c\":1},\"s\":{\"c\":1}}\n",
            ),
            (
                "a: !!null {b: 1}\nq: {c: 3}\n",
                ".[].c = 1",
                "{\"a\":{\"c\":1},\"q\":{\"c\":1}}\n",
            ),
        ],
        &["-o=json", "-I=0"],
    )
}

/// `|=`, `+=` and `with` read the node they write, so the container itself counts too.
#[test]
fn test_3563_an_update_of_a_null_tagged_container() -> Result<()> {
    check(
        &[
            (MAP, ".a += {\"q\": 1}", "{\"a\":{\"q\":1},\"z\":9}\n"),
            (MAP, ".a *= {\"q\": 1}", "{\"a\":{\"q\":1},\"z\":9}\n"),
            (MAP, ".a |= {\"q\": 1}", "{\"a\":{\"q\":1},\"z\":9}\n"),
            (MAP, "with(.a; .c = 2)", "{\"a\":{\"c\":2},\"z\":9}\n"),
            (SEQ, ".s += [3]", "{\"s\":[3]}\n"),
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
            (MAP, "del(.a.c)", "a: !!null\nz: 9\n"),
            (MAP, "del(.a.b, .z)", "a: !!null\n"),
            (MAP, "del(.a[])", "a: []\nz: 9\n"),
            (MAP, "del(.a)", "z: 9\n"),
            (SEQ, "del(.s[0])", "s: []\n"),
            (ITEMS, "del(.l[0].b)", "l: [!!null '', {b: 2}]\n"),
        ],
        &[],
    )
}

/// The rest of the document keeps its comments and spelling, in every document of the stream.
#[test]
fn test_3563_the_rest_of_the_document_is_kept() -> Result<()> {
    check(
        &[
            (
                "# top\na: !!null\n  b: 1 # hi\n  d: {e: 1}\n# hz\nz: 0x1f # c\n",
                ".a.c = 2",
                "# top\na:\n  c: 2\n# hz\nz: 0x1f # c\n",
            ),
            (
                "a: !!null {b: 1}\n---\na: !!null {b: 1}\nq: 1\n",
                ".a.c = 2",
                "a:\n  c: 2\n---\na:\n  c: 2\nq: 1\n",
            ),
            (MAP, ".a.b style = \"double\"", "a:\n  b: \"null\"\nz: 9\n"),
        ],
        &[],
    )
}

/// Not yq's answer: it drops the content of every such container as it reads the document. Here one
/// the program does not write through keeps it, and so does any beside an alias or a merge key, or
/// under a program that asks for a line number.
#[test]
fn test_3563_other_null_tagged_containers_keep_their_content() -> Result<()> {
    check(
        &[
            (MAP, ".z = 1", "a: !!null {b: 1, d: 2}\nz: 1\n"),
            (
                "a: !!null {b: 1}\nq: !!null {r: 1}\n",
                ".a.c = 2",
                "a:\n  c: 2\nq: !!null {r: 1}\n",
            ),
            (
                "a: !!null {b: 1}\nx: &x 1\ny: *x\n",
                ".a.c = 2",
                "a: !!null {b: 1, c: 2}\nx: &x 1\ny: *x\n",
            ),
            (
                "a: !!null {b: 1}\nm: {<<: {k: 1}}\n",
                ".a.c = 2 | .a",
                "!!null {b: 1, c: 2}\n",
            ),
            (
                "a: !!null {b: 1}\nz: 9\n",
                ".a.c = (.z | line | . * 0)",
                "a: !!null {b: 1, c: 0}\nz: 9\n",
            ),
            ("!!null {b: 1}\n", ".c = 2", "!!null {b: 1, c: 2}\n"),
        ],
        &[],
    )
}

#[test]
fn test_3563_errors_name_the_null() -> Result<()> {
    for (filter, want) in [
        (
            ".a | keys",
            "cannot get keys of !!null, keys only works for maps and arrays",
        ),
        (".a[-1] = 5", "index [-1] out of range, array size is 0"),
    ] {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, MAP, &[])?;
        assert_eq!(code, 1, "{filter}");
        assert!(stderr.contains(want), "{filter}: {stderr}");
    }
    Ok(())
}
