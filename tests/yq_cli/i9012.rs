//! #9012: a write above an anchor is told from one below it however its target is spelled:
//! `setpath`'s numeric steps, a negative index and an iteration (#9000 covered keys and indices).
//!
//! Every expectation was captured from pinned yq v4.53.3 (`-o=json -I=0`).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// An anchor inside a sequence, and an alias of it outside.
const DOC: &str = "l: [{k: &p {n: 1}}]\nq: *p\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn a_replacement_spelled_with_setpath_or_an_iteration_is_not_copied_9012() -> Result<()> {
    let replaced = r#"{"l":[{"k":{"n":5}}],"q":{"n":1}}"#;
    check(&[
        (r#"setpath(["l", 0]; {"k": {"n": 5}})"#, replaced),
        (r#"setpath(["l", -1]; {"k": {"n": 5}})"#, replaced),
        (r#".l[-1] = {"k": {"n": 5}}"#, replaced),
        (r#".l[] = {"k": {"n": 5}}"#, replaced),
        (r#".l[] |= {"k": {"n": 5}}"#, replaced),
        (
            r#".[] = [{"k": {"n": 5}}]"#,
            r#"{"l":[{"k":{"n":5}}],"q":[{"k":{"n":5}}]}"#,
        ),
        (
            r#".l[] = {"k": {"n": 5}} | .q.n = 3"#,
            r#"{"l":[{"k":{"n":5}}],"q":{"n":3}}"#,
        ),
    ])
}

/// An iteration whose body writes the anchored node, or writes nothing new, still reaches it.
#[test]
fn an_iterating_edit_of_the_anchored_node_still_reaches_its_aliases_9012() -> Result<()> {
    check(&[
        (".l[] |= (.k.n = 5)", r#"{"l":[{"k":{"n":5}}],"q":{"n":5}}"#),
        (".[] |= .", r#"{"l":[{"k":{"n":1}}],"q":{"n":1}}"#),
        (
            ".[] |= . | .q.n = 7",
            r#"{"l":[{"k":{"n":7}}],"q":{"n":7}}"#,
        ),
    ])
}

/// A numeric step into a mapping names its key, here the key `1`.
#[test]
fn a_numeric_step_into_a_mapping_names_its_key_9012() -> Result<()> {
    let out = r#"{"m":{"1":{"k":{"n":5}}},"q":{"n":1}}"#;
    for filter in [
        r#".m[1] = {"k": {"n": 5}}"#,
        r#"setpath(["m", 1]; {"k": {"n": 5}})"#,
        r#".m[] = {"k": {"n": 5}}"#,
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(
            filter,
            "m: {1: {k: &p {n: 1}}}\nq: *p\n",
            &["-o=json", "-I=0"],
        )?;
        assert_eq!(
            (stdout.trim_end(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
