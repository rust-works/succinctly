//! #10258: yq's `type` is another spelling of `tag`, assignment included, and a dangling
//! `.a | type = "x"` is refused (it printed the node, so that `-i` replaced the file with it).
//! Every expected output was captured live from yq v4.53.3.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const DOC: &str = "a: 1\nb: x\n";

#[test]
fn type_assigns_as_tag_does_10258() -> Result<()> {
    let cases = [
        (r#".a type = "!!str""#, "a: \"1\"\nb: x\n"),
        (r#".a type="!!str""#, "a: \"1\"\nb: x\n"),
        (r#".a type |= "!!float""#, "a: !!float 1\nb: x\n"),
        (r#".b type |= . + "x""#, "a: 1\nb: !<xx> x\n"),
        (r#".["a"] type = "!!str""#, "a: \"1\"\nb: x\n"),
        (r#".[] type = "!foo""#, "a: !foo 1\nb: !foo x\n"),
        (r#". type = "!x""#, "!x\na: 1\nb: x\n"),
        (r#".a |= (. type = "!!str")"#, "a: \"1\"\nb: x\n"),
        (r#"with(.a; . type = "!!str")"#, "a: \"1\"\nb: x\n"),
        // Not an assignment to `type`.
        (r#".a | type == "!!int""#, "true\n"),
        (r".a | type", "!!int\n"),
        (r#".a | (type) = "x""#, "1\n"),
        (r#".a | type() = "x""#, "1\n"),
    ];
    for (filter, want) in cases {
        let (stdout, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_dangling_type_assignment_is_refused_10258() -> Result<()> {
    let filters = [
        r#".a | type = "!!str""#,
        r#".a | type |= "!!str""#,
        r".a | type = .b",
        r#".a | type = "!!str" | type"#,
        r#".[] | type = "x""#,
        r#"type = "x""#,
        r#"with(.a; type = "x")"#,
        r#".a |= (type = "x")"#,
    ];
    for filter in filters {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
        assert!(
            stderr.contains("expects 2 args but there is 1"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
