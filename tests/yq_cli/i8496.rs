//! `.[$k]` over a slice's `parent` reads the element off the slice as the literal `.[n]` does
//! (#8496), not through a copy of the whole slice written out and indexed again for every member:
//! `[.a[1:] | .[] | key as $k | parent | .[$k] | line] | length` over 15,000 members took 5.46 s,
//! and takes 0.034 s, where `.a | .[]` takes 0.026 s (Apple M4 Pro). What it answers stays as it
//! was; the expected rows are yq v4.53.3's.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a:\n  - v0 # c0\n  - v1\n  - [x, y]\n  - v3\n";

#[test]
fn a_computed_index_over_a_slice_parent_answers_as_yq_does() -> Result<()> {
    for (filter, want) in [
        (
            "[.a[1:] | .[] | key as $k | parent | .[$k]]",
            r#"["v1",["x","y"],"v3"]"#,
        ),
        (
            "[.a[1:] | .[] | key as $k | parent | .[$k] | key]",
            "[0,1,2]",
        ),
        (
            "[.a[1:] | .[] | key as $k | parent | .[$k] | parent | length]",
            "[3,3,3]",
        ),
        (
            "[.a[1:] | .[] | 2 as $k | parent | .[$k]]",
            r#"["v3","v3","v3"]"#,
        ),
        (
            "[.a[1:] | .[] | 9 as $k | parent | .[$k]]",
            "[null,null,null]",
        ),
        // A negative key keeps the evaluator's route, and yq's rule for one out of range.
        (
            "[.a[1:] | .[] | -1 as $k | parent | .[$k]]",
            r#"["v3","v3","v3"]"#,
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter}");
    }
    let (_, err, code) = run_yq_stdin_with_stderr(
        "[.a[1:] | .[] | -9 as $k | parent | .[$k]]",
        DOC,
        &["-o=json", "-I=0"],
    )?;
    assert_eq!(
        (err.trim_end(), code),
        ("Error: index [-9] out of range, array size is 3", 1)
    );
    Ok(())
}
