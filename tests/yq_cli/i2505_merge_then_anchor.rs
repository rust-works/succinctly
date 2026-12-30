//! #2505: a merge or an addition on the document root copies the anchor in yq and leaves its
//! aliases on the old node, so a later write to the anchor does not reach them. yq's JSON shows
//! that; its YAML text prints a `*x` that reads back as the new value. The YAML here holds the
//! value of the JSON (ADR-0018). JSON values are captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: [&str; 2] = ["-o=json", "-I=0"];
const DOC: &str = "a: &x 1\nb: *x\n";

#[test]
#[rustfmt::skip]
fn test_root_merge_then_anchor_write_prints_the_value_yq_holds_2505() -> Result<()> {
    for (filter, yaml, json) in [
        // yq's YAML: `a: &x 9` / `b: *x` / `n: 1`.
        (r#". *= {"n": 1} | .a = 9"#, "a: &x 9\nb: 1\nn: 1\n", r#"{"a":9,"b":1,"n":1}"#),
        (r#". += {"n": 1} | .a = 9"#, "a: &x 9\nb: 1\nn: 1\n", r#"{"a":9,"b":1,"n":1}"#),
        (r#". * {"n": 1} | .a = 9"#, "a: &x 9\nb: 1\nn: 1\n", r#"{"a":9,"b":1,"n":1}"#),
        (r#". + {"n": 1} | .a = 9"#, "a: &x 9\nb: 1\nn: 1\n", r#"{"a":9,"b":1,"n":1}"#),
        (r#". = . * {"n": 1} | .a = 9"#, "a: &x 9\nb: 1\nn: 1\n", r#"{"a":9,"b":1,"n":1}"#),
        // With no write after the merge, or the write before it, both tools print the alias.
        (r#". *= {"n": 1}"#, "a: &x 1\nb: *x\nn: 1\n", r#"{"a":1,"b":1,"n":1}"#),
        (r#".a = 9 | . *= {"n": 1}"#, "a: &x 9\nb: *x\nn: 1\n", r#"{"a":9,"b":9,"n":1}"#),
        (r".n = 1 | .a = 9", "a: &x 9\nb: *x\nn: 1\n", r#"{"a":9,"b":9,"n":1}"#),
    ] {
        assert_eq!(run_yq_stdin(filter, DOC, &[])?, (yaml.to_string(), 0), "{filter}");
        assert_eq!(run_yq_stdin(filter, DOC, &JSON)?, (format!("{json}\n"), 0), "{filter} as JSON");
    }
    Ok(())
}
