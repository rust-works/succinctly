//! #8379: `delpaths` on a `null` root refused a `null`, boolean or array key whenever any path
//! had more under it, before it walked a single run. jq asks run by run in sorted order: a run
//! whose first path ends at the key deletes it without reading it (`jv_dels` on a `null` is
//! `null`), and only a run it reads with `jv_get` is refused, so the first such run names the
//! key. `null | delpaths([[false],[false,1]])` is `null` there, and
//! `null | delpaths([[true,1],[[0],1]])` names the boolean, which sorts first.
//!
//! The rows run on every route [`super::i8310::check`] does. Every expected answer was captured
//! from `/usr/bin/jq` (1.7.1, macOS arm64) with the same program and input (`-n` where the row
//! has none).

use anyhow::Result;

use super::i8310::check;

/// A run whose first path ends at its key never reads it, whatever is under it.
#[test]
fn delpaths_on_null_deletes_a_key_before_reading_it_8379() -> Result<()> {
    check(&[
        ("null | delpaths([[false],[false,1]])", "", "null\n", "", 0),
        (
            r#"null | delpaths([[null],[null,"a"]])"#,
            "",
            "null\n",
            "",
            0,
        ),
        ("null | delpaths([[[1]],[[1],0]])", "", "null\n", "", 0),
        // `[true]` sorts before `[true,nan]`, so the NaN is never reached.
        (
            "null | try (delpaths([[true,nan],[true]])) catch .",
            "",
            "null\n",
            "",
            0,
        ),
        (
            r#"null | try delpaths([["a",0],[[1]],[{"start":0},0]]) catch ."#,
            "",
            "null\n",
            "",
            0,
        ),
        // The same over a document read from standard input.
        ("delpaths([[false],[false,1]])", "null\n", "null\n", "", 0),
    ])
}

/// A run that is read names its key, and the first in sorted order wins.
#[test]
fn delpaths_on_null_names_the_first_key_it_reads_8379() -> Result<()> {
    const ARRAY: &str = "\"Cannot index null with array\"\n";
    const BOOLEAN: &str = "\"Cannot index null with boolean\"\n";
    check(&[
        // `[true]` deletes `true` unread, so the array key is the first one read.
        (
            r#"null | try delpaths([[true,("nan"|fromjson)],[[0],1],["a"],[true],[1,2]]) catch ."#,
            "",
            ARRAY,
            "",
            0,
        ),
        (
            "null | try delpaths([[true,1],[[0],1]]) catch .",
            "",
            BOOLEAN,
            "",
            0,
        ),
        (
            "null | try delpaths([[false],[true,0],[null,1]]) catch .",
            "",
            "\"Cannot index null with null\"\n",
            "",
            0,
        ),
        (
            "null | try delpaths([[[1]],[[1],0],[true,0]]) catch .",
            "",
            BOOLEAN,
            "",
            0,
        ),
        (
            "null | delpaths([[[1],0]])",
            "",
            "",
            "jq: error (at <unknown>): Cannot index null with array\n",
            5,
        ),
        (
            "try delpaths([[true,1],[[0],1]]) catch .",
            "null\n",
            BOOLEAN,
            "",
            0,
        ),
    ])
}
