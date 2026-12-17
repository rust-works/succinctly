//! #9105: yq's `setpath` writes the node it is given, so inside `with(PATH; BODY)` it changes the
//! node as an assignment or a `del` does (#6840): `with(.a[0]; setpath(["q"]; 1))` adds `q`. The
//! body treated it as a value and discarded it, so the write was lost, under `-i` too. A
//! `setpath` in the body of `|=` is kept the same way next to other writes (#6854). Every row was
//! captured from yq v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];

/// `a: {z: 1, b: 2, l: [3, 1, 2]}` / `b: 2`.
const MAP: &str = "a: {z: 1, b: 2, l: [3, 1, 2]}\nb: 2\n";

/// `a: [{x: 1}, {x: 2}]` / `b: 2`.
const SEQ: &str = "a: [{x: 1}, {x: 2}]\nb: 2\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!((stdout.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_with_keeps_a_setpath_body_9105() -> Result<()> {
    check(
        SEQ,
        &[
            (
                "with(.a[0]; setpath([\"q\"]; 1))",
                "{\"a\":[{\"x\":1,\"q\":1},{\"x\":2}],\"b\":2}\n",
            ),
            (
                "with(.a[]; setpath([\"q\"]; 1))",
                "{\"a\":[{\"x\":1,\"q\":1},{\"x\":2,\"q\":1}],\"b\":2}\n",
            ),
            (
                "with(.a[1]; setpath([\"q\"]; .x))",
                "{\"a\":[{\"x\":1},{\"x\":2,\"q\":2}],\"b\":2}\n",
            ),
        ],
    )?;
    check(
        MAP,
        &[
            (
                "with(.a; setpath([\"z\"]; 9))",
                "{\"a\":{\"z\":9,\"b\":2,\"l\":[3,1,2]},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"n\", \"m\"]; 9))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"n\":{\"m\":9}},\"b\":2}\n",
            ),
            ("with(.a; setpath([]; 9))", "{\"a\":9,\"b\":2}\n"),
            (
                "with(.a; setpath([\"l\", 0]; 9))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[9,1,2]},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"q\"]; .z))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.zz; setpath([\"q\"]; 1))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2]},\"b\":2,\"zz\":{\"q\":1}}\n",
            ),
            (
                "with(.a.l[]; setpath([]; 0))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[0,0,0]},\"b\":2}\n",
            ),
            (
                "with(.a; (setpath([\"q\"]; 1)))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
        ],
    )
}

#[test]
fn test_with_keeps_a_setpath_in_a_pipe_or_comma_9105() -> Result<()> {
    // A stage after `setpath` runs on the changed node; a value after it is discarded.
    check(
        MAP,
        &[
            (
                "with(.a; setpath([\"q\"]; .z) | .r = 1)",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1,\"r\":1},\"b\":2}\n",
            ),
            (
                "with(.a; select(.z == 1) | setpath([\"q\"]; 1))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.a; select(.z == 2) | setpath([\"q\"]; 1))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2]},\"b\":2}\n",
            ),
            (
                "with(.a; .l | setpath([0]; 9))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[9,1,2]},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"q\"]; 1) | .q)",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"q\"]; 1) | 5)",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"q\"]; 1) | .z = 5)",
                "{\"a\":{\"z\":5,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"q\"]; 1) | .l | setpath([0]; 7))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[7,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"q\"]; 1), setpath([\"r\"]; 2))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1,\"r\":2},\"b\":2}\n",
            ),
            (
                "with(.a; setpath([\"q\"]; 1), 5)",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.a; . as $x | setpath([\"q\"]; $x.z))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
            (
                "with(.a; .l[] as $v | setpath([\"q\"]; $v))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":2},\"b\":2}\n",
            ),
        ],
    )
}

#[test]
fn test_update_body_keeps_a_setpath_beside_other_writes_9105() -> Result<()> {
    check(
        MAP,
        &[
            (
                ".a |= (setpath([\"q\"]; 1), .y = 1)",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1,\"y\":1},\"b\":2}\n",
            ),
            (
                ".a |= (.y = 1, setpath([\"q\"]; 1))",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"y\":1,\"q\":1},\"b\":2}\n",
            ),
            (
                ".a |= (setpath([\"q\"]; 1) | .y = 1)",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1,\"y\":1},\"b\":2}\n",
            ),
            (
                ".a |= setpath([\"q\"]; 1)",
                "{\"a\":{\"z\":1,\"b\":2,\"l\":[3,1,2],\"q\":1},\"b\":2}\n",
            ),
        ],
    )
}

#[test]
fn test_with_setpath_keeps_comments_9105() -> Result<()> {
    let (stdout, code) = run_yq_stdin(
        "with(.a; setpath([\"q\"]; 1))",
        "a: # keep\n  x: 1 # one\nb: 2\n",
        &[],
    )?;
    assert_eq!(
        (stdout.as_str(), code),
        ("a: # keep\n  x: 1 # one\n  q: 1\nb: 2\n", 0)
    );
    Ok(())
}

#[test]
fn test_with_setpath_is_written_in_place_9105() -> Result<()> {
    let mut file = NamedTempFile::new()?;
    file.write_all(b"a: [{x: 1}]\nb: 2\n")?;
    let (_, stderr, code) =
        run_yq_files("with(.a[0]; setpath([\"q\"]; 1))", &[file.path()], &["-i"])?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "a: [{x: 1, q: 1}]\nb: 2\n"
    );
    Ok(())
}

#[test]
fn test_with_setpath_of_several_values_still_raises_9105() -> Result<()> {
    // yq: `SETPATH: expected single value on RHS but found 2`.
    let (_, code) = run_yq_stdin("with(.a; setpath([\"q\"]; 1, 2))", MAP, JSON)?;
    assert_ne!(code, 0);
    Ok(())
}

#[test]
fn test_with_setpath_runs_its_targets_first_to_last_9105() -> Result<()> {
    // yq's `with` raises the first target's error, its `|=` the last one's (#8209).
    for (filter, want) in [
        ("with(.a[]; setpath([\"q\"]; error(.x | tostring)))", "1"),
        (
            "with(.a[]; select(true) | setpath([\"q\"]; error(.x | tostring)))",
            "1",
        ),
        (".a[] |= setpath([\"q\"]; error(.x | tostring))", "2"),
    ] {
        let (_, stderr, code) = run_yq_stdin_with_stderr(filter, SEQ, JSON)?;
        assert_ne!(code, 0, "{filter}");
        assert_eq!(stderr.trim_end(), format!("Error: {want}"), "{filter}");
    }
    Ok(())
}

#[test]
fn test_with_setpath_after_a_fan_out_writes_nothing_9105() -> Result<()> {
    let doc = "a: {l: [3, 1, 2]}\n";
    // One node reaches it: written, as in yq.
    let (stdout, code) = run_yq_stdin("with(.a; .l | setpath([0]; 0))", doc, JSON)?;
    assert_eq!((stdout.as_str(), code), ("{\"a\":{\"l\":[0,1,2]}}\n", 0));
    // Several nodes reach it: yq refuses (`expected single path but found 3 results instead`);
    // here it keeps the reading it had before #9105 and writes nothing (limitations.md).
    for filter in [
        "with(.a; .l[] | setpath([]; 0))",
        "with(.a; (.l, .z) | setpath([\"k\"]; 0))",
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(
            (stdout.as_str(), code),
            ("{\"a\":{\"l\":[3,1,2]}}\n", 0),
            "{filter}"
        );
    }
    Ok(())
}
