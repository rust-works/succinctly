//! #8453: a slice followed by an index read with navigation after it (`.a[1:] | .[0].id`, `| .[0][1]`)
//! is answered from the slice's range, as `.a[1:] | .[0] | .id` already was (#4195, #4406), instead of
//! building the whole slice to read one element of it. These rows pin the answers, errors and `?`
//! around that read: a chain step that raises, `null` past either end of the slice, negative
//! indices, computed bounds, a `?` on either stage or a step, and a target that is not an array.
//! Every expected string was captured from `/usr/bin/jq` 1.7.1 (`-c`, macOS arm64).

use anyhow::Result;

use crate::run_jq_full;

const DOC: &str = "{\"a\":[{\"id\":1,\"name\":\"x\"},{\"id\":2,\"name\":\"y\"},{\"id\":3,\"b\":{\"c\":[7,8]}},5,\"str\",null,[9,10]],\"k\":1,\"s\":\"hello\",\"n\":null}";

/// `(program, stdout, stderr, exit status)`, each run over [`DOC`].
const ROWS: &[(&str, &str, &str, i32)] = &[
    (".a[1:] | .[0].id", "2\n", "", 0),
    (".a[1:] | .[1].id", "3\n", "", 0),
    (".a[1:] | .[-1][1]", "10\n", "", 0),
    (".a[1:] | .[-1][-1]", "10\n", "", 0),
    (".a[1:] | .[1].b.c[1]", "8\n", "", 0),
    (".a[1:] | .[1].b.c[-1]", "8\n", "", 0),
    (".a[1:] | .[1].b.missing", "null\n", "", 0),
    (".a[1:] | .[0][\"name\"]", "\"y\"\n", "", 0),
    (".a[1:] | .[0]?.id", "2\n", "", 0),
    (".a[1:]? | .[0].id", "2\n", "", 0),
    (".a[1.5:] | .[0].id", "2\n", "", 0),
    (".a[1:] | .[1.7].id", "3\n", "", 0),
    (".a[1:] | .[50].id", "null\n", "", 0),
    (".a[1:] | .[-50].id", "null\n", "", 0),
    (".a[1:] | .[4].id", "null\n", "", 0),
    (".a[1:3] | .[5].id", "null\n", "", 0),
    (".a[:-1] | .[-1][0]", "null\n", "", 0),
    (".a[-2:] | .[0].id", "null\n", "", 0),
    (".a[2:1] | .[0].id", "null\n", "", 0),
    (
        ".a[1:] | .[2].id",
        "",
        "jq: error (at <stdin>:0): Cannot index number with string \"id\"\n",
        5,
    ),
    (
        ".a[1:] | .[3].id",
        "",
        "jq: error (at <stdin>:0): Cannot index string with string \"id\"\n",
        5,
    ),
    (
        ".a[1:] | .[5].id",
        "",
        "jq: error (at <stdin>:0): Cannot index array with string \"id\"\n",
        5,
    ),
    (
        ".a[1:] | .[-1].id",
        "",
        "jq: error (at <stdin>:0): Cannot index array with string \"id\"\n",
        5,
    ),
    (
        ".a[1:] | .[0].id.x",
        "",
        "jq: error (at <stdin>:0): Cannot index number with string \"x\"\n",
        5,
    ),
    (".a[1:] | .[2].id?", "", "", 0),
    (".a[1:] | .[5].id?", "", "", 0),
    (
        "try (.a[1:] | .[2].id) catch .",
        "\"Cannot index number with string \\\"id\\\"\"\n",
        "",
        0,
    ),
    (".a[.k:] | .[0].id", "2\n", "", 0),
    (".a[.k:] | .[0].id | . + 1", "3\n", "", 0),
    (".a[1:] | .[0].id | tostring", "\"2\"\n", "", 0),
    (
        "[range(0;3) as $i | .a[$i:] | .[0].name]",
        "[\"x\",\"y\",null]\n",
        "",
        0,
    ),
    (
        "[range(0;3) as $i | .a[$i:] | .[0].id?]",
        "[1,2,3]\n",
        "",
        0,
    ),
    (
        ".s[1:] | .[0].id",
        "",
        "jq: error (at <stdin>:0): Cannot index string with number\n",
        5,
    ),
    (".n[1:] | .[0].id", "null\n", "", 0),
    (".missing[1:] | .[0].id", "null\n", "", 0),
    (
        ".k[1:] | .[0].id",
        "",
        "jq: error (at <stdin>:0): Cannot index number with object\n",
        5,
    ),
    (
        ".[1:] | .[0].id",
        "",
        "jq: error (at <stdin>:0): Cannot index object with object\n",
        5,
    ),
    ("[.a[]] | .[1:] | .[0].id", "2\n", "", 0),
];

#[test]
fn a_chained_read_after_a_slice_answers_as_jq_does_8453() -> Result<()> {
    for (program, stdout, stderr, status) in ROWS {
        let (out, err, code) = run_jq_full(&["-c", program], Some(DOC))?;
        assert_eq!(
            (out.as_str(), err.as_str(), code),
            (*stdout, *stderr, *status),
            "{program}"
        );
    }
    Ok(())
}

/// jq rejects a document with a malformed value anywhere, and the chained read, like `.[0]` and
/// the unchained `| .[0] | .id`, converts only the element it names, so a malformed element
/// elsewhere in the range does not raise (`docs/compliance/jq/limitations.md` § A fused slice read
/// does not validate the rest of the range). A read that names it still does.
#[test]
fn a_chained_read_converts_only_the_element_it_names_8453() -> Result<()> {
    let input = "[{\"id\":1},1.2.3,{\"id\":3}]";
    for (program, stdout, status) in [
        (".[0:] | .[0].id", "1\n", 0),
        (".[0:] | .[0] | .id", "1\n", 0),
        (".[0:] | .[-1].id", "3\n", 0),
        (".[0:] | .[1].id", "", 5),
    ] {
        let (out, _, code) = run_jq_full(&["-c", program], Some(input))?;
        assert_eq!((out.as_str(), code), (stdout, status), "{program}");
    }
    Ok(())
}
