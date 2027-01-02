//! #10270: yq's `contains` of a string literal is `false` on a node whose tag is not `!!str`.
//! Expected output is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const SCALARS: &str = "d: 2020-01-02\n\
                       q: \"2020-01-02\"\n\
                       s: !!str 2020-01-02\n\
                       b: !!binary YWI=\n\
                       f: !foo ab\n\
                       v: !<tag:yaml.org,2002:str> 2020-01-02\n\
                       ns: ! 2020-01-02\n";

#[test]
fn test_contains_literal_reads_the_tag_10270() -> Result<()> {
    for (filter, expected) in [
        (
            r#"(.d, .q, .s, .v, .ns) | contains("2020")"#,
            "false\ntrue\ntrue\ntrue\nfalse\n",
        ),
        (r#"(.b, .f) | contains("")"#, "false\nfalse\n"),
        (r#".d | (contains(("2020")))"#, "false\n"),
        // An argument that is not a literal is compared as before.
        (".d | contains(.)", "true\n"),
        (".f | contains(.)", "true\n"),
    ] {
        let (output, code) = run_yq_stdin(filter, SCALARS, &[])?;
        assert_eq!((output.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_select_by_contains_drops_non_string_items_10270() -> Result<()> {
    let input = "sl:\n\
                 - w: 2020-01-02\n  n: 1\n\
                 - w: \"2020-01-03\"\n  n: 2\n\
                 - w: !!binary YWI=\n  n: 3\n\
                 - w: !foo 2020\n  n: 4\n\
                 - w: abc\n  n: 5\n";
    let filter = r#"[.sl[] | select(.w | contains("20")) | .n]"#;
    let (output, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!((output.as_str(), code), ("- 2\n", 0), "{filter}");
    Ok(())
}

#[test]
fn test_contains_of_a_quoted_date_stays_true_off_the_source_text_10270() -> Result<()> {
    let yaml = "q: \"2020-01-02\"\n";
    let json = "{\"d\":\"2020-01-02\"}\n";
    let from_json: &[&str] = &["-p", "json", "-o", "yaml"];
    for (input, args, filter, expected) in [
        (
            yaml,
            &["--eval-all"][..],
            r#"[.q | contains("2")]"#,
            "- true\n",
        ),
        (yaml, &[], r#".x = 1 | .q | contains("2")"#, "true\n"),
        (json, from_json, r#".d | contains("2020")"#, "true\n"),
        (json, from_json, r#"[.d | contains("2")]"#, "- true\n"),
        (json, from_json, r#".x = 1 | .d | contains("2")"#, "true\n"),
    ] {
        let (output, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!((output.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
