//! #9104: yq reads a `setpath` path once over every node that reaches the call and requires one
//! result. The right side of an assignment (a `map` there included) and the body of `with` ran the
//! call once per node instead, so `.c = (.a[] | setpath(["q"]; 1))` wrote a value where yq refuses.
//! Every row was captured from yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "a: [{x: 1}, {x: 2}]\nb: 2\nm: {l: [3, 1, 2], o: [5]}\ne: []\n";
const JSON: &[&str] = &["-o=json", "-I=0"];

/// Each row is `(filter, the number of paths yq finds)` over [`DOC`].
fn check_refused(rows: &[(&str, usize)]) -> Result<()> {
    for (filter, found) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, JSON)?;
        let want =
            format!("Error: SETPATH: expected single path but found {found} results instead");
        assert_eq!(
            (stdout.as_str(), stderr.trim_end(), code),
            ("", want.as_str(), 1),
            "{filter}"
        );
    }
    Ok(())
}

/// Each row is `(filter, yq's output line)` over [`DOC`].
fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!((stdout, code), (format!("{want}\n"), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_an_assignment_refuses_a_setpath_of_several_nodes_9104() -> Result<()> {
    check_refused(&[
        (r#".c = (.a[] | setpath(["q"]; 1))"#, 2),
        (r#".c = (.a | .[] | setpath((["q"]); 1) | .x)"#, 2),
        (r#".c = [.a[] | setpath(["q"]; 1)]"#, 2),
        (r#".c += (.a[] | setpath(["q"]; 1))"#, 2),
        (r#".c = (.a | map(setpath(["q"]; 1)))"#, 2),
        (".c = ((.b, .m) | setpath([]; 1))", 2),
        // `.zz` is no node on a right side: yq creates nothing there.
        (".c = ((.zz, .b, .m) | setpath([]; 1))", 2),
        (".c = (.m | map(setpath([]; 0)))", 2),
        (r#".a |= map(setpath(["q"]; 1))"#, 2),
        (r#".a |= [.[] | setpath(["q"]; 1)]"#, 2),
        (r#"with(.a; . |= map(setpath(["q"]; 1)))"#, 2),
    ])
}

#[test]
fn test_with_refuses_a_setpath_of_several_nodes_9104() -> Result<()> {
    check_refused(&[
        ("with(.m; .l[] | setpath([]; 0))", 3),
        ("with(.m; (.l[] | setpath([]; 0)))", 3),
        ("with(.m; .n = 1 | .l[] | setpath([]; 0))", 3),
        (r#"with(.m; (.z, .y) | setpath(["k"]; 0))"#, 2),
        (r#"with(.m; (.l, .y) | setpath(["k"]; 0))"#, 2),
        ("with(.; .a[] | .x | setpath([]; 0))", 2),
        // The path count comes before the value is read.
        (r#"with(.m; .l[] | setpath([]; error("v")))"#, 3),
    ])
}

/// One node, or none, is no error: these programs run in yq.
#[test]
fn test_a_setpath_of_one_node_after_a_fan_out_still_runs_9104() -> Result<()> {
    check(&[
        ("with(.m; .o[] | setpath([]; 0)) | .m.o", "[0]"),
        ("with(.; .m.o[] | setpath([]; . + 1)) | .m.o", "[6]"),
        ("with(.m; .zz[] | setpath([]; 0)) | .m.zz", "[]"),
        ("with(.b; .[] | setpath([]; 0)) | .b", "2"),
        (r#".c = (.e[] | setpath(["q"]; 1)) | .c"#, "null"),
        // yq reads the right side only where there is a target.
        (r#".zz[] = (.a[] | setpath(["q"]; 1)) | .zz"#, "[]"),
        (".c = (.a[] | .zz | setpath([]; 0)) | .c", "null"),
        (".m.o |= map(setpath([]; 1)) | .m.o", "[1]"),
        (".zz |= (.[] | setpath([]; 1)) | .zz", "[]"),
        // Each parent's `map` counts its own members, and `with_entries` runs its body for each.
        (".c = [.a[] | map(setpath([]; 0))] | .c", "[[0],[0]]"),
        (
            r#".a[0] |= with_entries(setpath(["value"]; 7)) | .a[0]"#,
            r#"{"x":7}"#,
        ),
    ])
}

/// A `select` ahead of the `setpath` is not counted: yq's `select(. == 1)` passes no alias of `1`,
/// where this one does, so a count would refuse a program that yq runs.
#[test]
fn test_a_select_before_a_setpath_is_not_counted_9104() -> Result<()> {
    let doc = "s: &S 1\nl: [*S, *S]\n";
    let filter = "with(.l; .[] | select(. == 1) | setpath([]; 0))";
    let (stdout, code) = run_yq_stdin(filter, doc, JSON)?;
    assert_eq!((stdout.as_str(), code), ("{\"s\":1,\"l\":[1,1]}\n", 0));
    Ok(())
}
