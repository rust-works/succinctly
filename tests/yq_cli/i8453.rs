//! #8453: a slice followed by an index read with navigation after it (`.a[1:] | .[0].id`, `| .[0][1]`)
//! is answered from the slice's range, as `.a[1:] | .[0] | .id` already was (#4195, #4406, and #8438
//! for a computed bound), instead of building the whole slice to read one element of it. These rows
//! pin yq's answers around that read: a step over a scalar answers nothing, a step over an array
//! raises, an index before the slice raises, `null` past its end, and an alias, a merge key and a
//! custom tag on the element read. Every expected string was captured from yq v4.53.3 (Homebrew,
//! `-o=json -I=0`, and with no flags for the YAML rows); the merge-key rows drop the warning yq prints
//! about `--yaml-fix-merge-anchor-to-spec`, which `succinctly yq` does not.
//! A field of an array raises with jq's text (`Cannot index array with string "id"`) where yq's is
//! `cannot index array with 'id' (strconv.ParseInt: ...)`: the recorded difference in wording of an
//! array-key refusal, as in `i8438.rs`.
//! `.a[1:] | .[1].b.c` has no YAML row: yq keeps the sequence's flow style (`[7, 8]`), which a
//! slice's element loses here, fused or built (a slice converts its elements to values).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "base: &b {id: 0, name: base}\na:\n  - {id: 1, name: x}\n  - {id: 2, name: y}\n  - {id: 3, b: {c: [7, 8]}}\n  - 5\n  - str\n  - null\n  - [9, 10]\n  - *b\n  - {<<: *b, name: merged}\n  - !custom {id: 9}\n  - {id: \"0x10\", q: 'single'}\nk: 1\ns: hello\nn: null\n";

/// `(filter, flags, stdout, stderr, exit status)`, each run over [`DOC`].
const ROWS: &[(&str, &[&str], &str, &str, i32)] = &[
    (".a[1:] | .[0].id", &["-o=json", "-I=0"], "2\n", "", 0),
    (".a[1:] | .[0].id", &[], "2\n", "", 0),
    (".a[1:] | .[1].id", &["-o=json", "-I=0"], "3\n", "", 0),
    (".a[1:] | .[1].id", &[], "3\n", "", 0),
    (
        ".a[1:] | .[-1].id",
        &["-o=json", "-I=0"],
        "\"0x10\"\n",
        "",
        0,
    ),
    (".a[1:] | .[-1].id", &[], "0x10\n", "", 0),
    (".a[1:] | .[-5][1]", &["-o=json", "-I=0"], "10\n", "", 0),
    (".a[1:] | .[-5][1]", &[], "10\n", "", 0),
    (".a[1:] | .[5][-1]", &["-o=json", "-I=0"], "10\n", "", 0),
    (".a[1:] | .[5][-1]", &[], "10\n", "", 0),
    (".a[1:] | .[1].b.c[1]", &["-o=json", "-I=0"], "8\n", "", 0),
    (".a[1:] | .[1].b.c[1]", &[], "8\n", "", 0),
    (".a[1:] | .[1].b.c[-1]", &["-o=json", "-I=0"], "8\n", "", 0),
    (".a[1:] | .[1].b.c[-1]", &[], "8\n", "", 0),
    (
        ".a[1:] | .[1].b.missing",
        &["-o=json", "-I=0"],
        "null\n",
        "",
        0,
    ),
    (".a[1:] | .[1].b.missing", &[], "null\n", "", 0),
    (
        ".a[1:] | .[0][\"name\"]",
        &["-o=json", "-I=0"],
        "\"y\"\n",
        "",
        0,
    ),
    (".a[1:] | .[0][\"name\"]", &[], "y\n", "", 0),
    (".a[1:] | .[0]?.id", &["-o=json", "-I=0"], "2\n", "", 0),
    (".a[1:] | .[0]?.id", &[], "2\n", "", 0),
    (".a[1:]? | .[0].id", &["-o=json", "-I=0"], "2\n", "", 0),
    (".a[1:]? | .[0].id", &[], "2\n", "", 0),
    (".a[1:] | .[1].b.c", &["-o=json", "-I=0"], "[7,8]\n", "", 0),
    (".a[1:] | .[50].id", &["-o=json", "-I=0"], "null\n", "", 0),
    (".a[1:] | .[50].id", &[], "null\n", "", 0),
    (".a[1:] | .[4].id", &["-o=json", "-I=0"], "null\n", "", 0),
    (".a[1:] | .[4].id", &[], "null\n", "", 0),
    (".a[1:3] | .[5].id", &["-o=json", "-I=0"], "null\n", "", 0),
    (".a[1:3] | .[5].id", &[], "null\n", "", 0),
    (".a[-2:] | .[0].id", &["-o=json", "-I=0"], "9\n", "", 0),
    (".a[-2:] | .[0].id", &[], "9\n", "", 0),
    (".a[2:1] | .[0].id", &["-o=json", "-I=0"], "null\n", "", 0),
    (".a[2:1] | .[0].id", &[], "null\n", "", 0),
    (
        ".a[1:] | .[-50].id",
        &["-o=json", "-I=0"],
        "",
        "Error: index [-50] out of range, array size is 10\n",
        1,
    ),
    (
        ".a[1:] | .[-50].id",
        &[],
        "",
        "Error: index [-50] out of range, array size is 10\n",
        1,
    ),
    (".a[1:] | .[2].id", &["-o=json", "-I=0"], "", "", 0),
    (".a[1:] | .[2].id", &[], "", "", 0),
    (".a[1:] | .[3].id", &["-o=json", "-I=0"], "", "", 0),
    (".a[1:] | .[3].id", &[], "", "", 0),
    (
        ".a[1:] | .[5].id",
        &["-o=json", "-I=0"],
        "",
        "Error: Cannot index array with string \"id\"\n",
        1,
    ),
    (
        ".a[1:] | .[5].id",
        &[],
        "",
        "Error: Cannot index array with string \"id\"\n",
        1,
    ),
    (".a[1:] | .[0].id.x", &["-o=json", "-I=0"], "", "", 0),
    (".a[1:] | .[0].id.x", &[], "", "", 0),
    (".a[1:] | .[2].id?", &["-o=json", "-I=0"], "", "", 0),
    (".a[1:] | .[2].id?", &[], "", "", 0),
    (".a[1:] | .[6].id", &["-o=json", "-I=0"], "0\n", "", 0),
    (".a[1:] | .[6].id", &[], "0\n", "", 0),
    (
        ".a[1:] | .[7].name",
        &["-o=json", "-I=0"],
        "\"merged\"\n",
        "",
        0,
    ),
    (".a[1:] | .[7].name", &[], "merged\n", "", 0),
    (".a[1:] | .[8].id", &["-o=json", "-I=0"], "9\n", "", 0),
    (".a[1:] | .[8].id", &[], "9\n", "", 0),
    (
        ".a[1:] | .[9].q",
        &["-o=json", "-I=0"],
        "\"single\"\n",
        "",
        0,
    ),
    (".a[1:] | .[9].q", &[], "single\n", "", 0),
    (
        ".a[1:] | .[9].id",
        &["-o=json", "-I=0"],
        "\"0x10\"\n",
        "",
        0,
    ),
    (".a[1:] | .[9].id", &[], "0x10\n", "", 0),
    (
        ".k as $i | .a[$i:] | .[0].id",
        &["-o=json", "-I=0"],
        "2\n",
        "",
        0,
    ),
    (".k as $i | .a[$i:] | .[0].id", &[], "2\n", "", 0),
    (
        ".a[(length - 9):] | .[0].name",
        &["-o=json", "-I=0"],
        "null\n",
        "",
        0,
    ),
    (".a[(length - 9):] | .[0].name", &[], "null\n", "", 0),
    (
        ".a[(.[0].id):] | .[0].id",
        &["-o=json", "-I=0"],
        "2\n",
        "",
        0,
    ),
    (".a[(.[0].id):] | .[0].id", &[], "2\n", "", 0),
    (".s[1:] | .[0].id", &["-o=json", "-I=0"], "", "", 0),
    (".s[1:] | .[0].id", &[], "", "", 0),
    (".n[1:] | .[0].id", &["-o=json", "-I=0"], "null\n", "", 0),
    (".n[1:] | .[0].id", &[], "null\n", "", 0),
    (
        ".missing[1:] | .[0].id",
        &["-o=json", "-I=0"],
        "null\n",
        "",
        0,
    ),
    (".missing[1:] | .[0].id", &[], "null\n", "", 0),
    (".k[1:] | .[0].id", &["-o=json", "-I=0"], "null\n", "", 0),
    (".k[1:] | .[0].id", &[], "null\n", "", 0),
    (
        "[.a[]] | .[1:] | .[0].id",
        &["-o=json", "-I=0"],
        "2\n",
        "",
        0,
    ),
    ("[.a[]] | .[1:] | .[0].id", &[], "2\n", "", 0),
    (
        ".a[1:] | .[0].id | . + 1",
        &["-o=json", "-I=0"],
        "3\n",
        "",
        0,
    ),
    (".a[1:] | .[0].id | . + 1", &[], "3\n", "", 0),
];

#[test]
fn a_chained_read_after_a_slice_answers_as_yq_does_8453() -> Result<()> {
    for (filter, flags, stdout, stderr, status) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, flags)?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*stdout, *stderr, *status),
            "{filter} {flags:?}"
        );
    }
    Ok(())
}
