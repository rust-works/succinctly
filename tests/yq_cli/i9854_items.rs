//! #9854: a write whose target starts with a `select` on `line`, `column` or `key`, run on an item the
//! program stepped down to, read each `line` as `0` and each `key` as empty, so it took every item or
//! none, with exit code 0. Every expected value is captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const JSON: &[&str] = &["-o=json", "-I=0"];
/// `a`'s items are on lines 3, 4 and 5, `s`'s on 7 and 9, and `m`'s members on 12 and 13.
const DOC: &str = "x: 1\na:\n  - 1\n  - 2\n  - 3\ns:\n  - n: a\n    v: {p: 1, q: [1, 2]}\n  - n: b\n    v: {p: 2, q: [3, 4]}\nm:\n  k: 1\n  j: 2\n";
const COMMENTS: &str = "# top\nx: 1 # cx\ns:\n  # hn\n  - n: a # na\n    v: 1 # va\n  # hm\n  - n: 'b' # nb\n    v: 2 # vb\nt:\n  - one # c1\n  # tw\n  - \"two\" # c2\n";
const TWO_DOCUMENTS: &str = "a: [1]\nb: 1\n---\na:\n  - 1\n  - 2\n";

fn check(flags: &[&str], doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((code, out.trim_end()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

/// `.s[] | select(line == 9).n = "z"`, in a pipe, a collection and `map`.
#[test]
#[rustfmt::skip]
fn a_write_on_each_item_selects_by_its_place_9854() -> Result<()> {
    check(JSON, DOC, &[
        (r#".s[] | select(line == 9).n = "z""#, "{\"n\":\"a\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"z\",\"v\":{\"p\":2,\"q\":[3,4]}}"),
        (r#".s[] | select(line == 0).n = "z""#, "{\"n\":\"a\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"b\",\"v\":{\"p\":2,\"q\":[3,4]}}"),
        (".a[] | select(line == 5) = 9", "1\n2\n9"),
        (".a[] | select(line == 0) = 9", "1\n2\n3"),
        (".a[] | select(line == 5) |= . + 1", "1\n2\n4"),
        (".a[] | select(line > 3) += 1", "1\n3\n4"),
        (".a[] | (select(line > 3) | select(. == 3)) = 9", "1\n2\n9"),
        (r#".m[] | select(key == "k") = 9"#, "9\n2"),
        (r#".m | select(key == "m").k = 9"#, r#"{"k":9,"j":2}"#),
        (r#".s[1] | select(line == 9 | not).n = "z""#, r#"{"n":"b","v":{"p":2,"q":[3,4]}}"#),
        (r#".s[] | (select(line == 9 and .n == "b") | .v.p) += 5"#, "{\"n\":\"a\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"b\",\"v\":{\"p\":7,\"q\":[3,4]}}"),
        (".s[] | del(select(line == 9).v)", "{\"n\":\"a\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"b\"}"),
        (r#".s[] | select(.n == "b") | select(key == 1).n = "z""#, r#"{"n":"z","v":{"p":2,"q":[3,4]}}"#),
        (r#".s[] | select(key == 0).n = "z" | select(key == 1).n = "y""#, "{\"n\":\"z\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"y\",\"v\":{\"p\":2,\"q\":[3,4]}}"),
        (r#".s[] | select(line == 9).n = "z" | .n"#, "\"a\"\n\"z\""),
        ("[.a[] | select(line == 5) = 9]", "[1,2,9]"),
        (".a | map(select(line == 5) = 9)", "[1,2,9]"),
        (".x = 5 | .a[] | select(line == 5) = 9", "1\n2\n9"),
        (".a[] | select(column == 5 and line == 4) = 9", "1\n9\n3"),
        (".a[] | select(line == 3 or . == 3) *= 7", "7\n2\n21"),
    ])
}

/// The body of a `with` or a `|=`.
#[test]
#[rustfmt::skip]
fn a_write_in_a_body_selects_by_its_place_9854() -> Result<()> {
    check(JSON, DOC, &[
        ("with(.a[]; select(line == 5) = 9) | .a", "[1,2,9]"),
        ("with(.a[]; select(line == 0) = 9) | .a", "[1,2,3]"),
        ("with(.a[]; select(line != 5) |= . + 1) | .a", "[2,3,3]"),
        (r#"with(.m[]; select(key == "k") += 8) | .m"#, r#"{"k":9,"j":2}"#),
        (r#"with(.s[]; select(key == 1).n = "z") | .s"#, r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"z","v":{"p":2,"q":[3,4]}}]"#),
        ("with(.s[]; del(select(key == 1).v)) | .s", r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"b"}]"#),
        (r#"with(.s[] | select(line > 7); select(key == 1).n = "z") | .s"#, r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"z","v":{"p":2,"q":[3,4]}}]"#),
        (".x = 5 | with(.a[]; select(line == 5) = 9) | .a", "[1,2,9]"),
        ("with(.a[]; select(line == 3) = 8) | with(.a[]; select(line == 5) = 9) | .a", "[8,2,9]"),
        (".a[] |= (select(line == 5) = 9) | .a", "[1,2,9]"),
        (r#".s[] |= (select(key == 1).n = "z") | .s"#, r#"[{"n":"a","v":{"p":1,"q":[1,2]}},{"n":"z","v":{"p":2,"q":[3,4]}}]"#),
    ])
}

/// Programs that were right as they are: the input itself, a `del` of the item, a later `line`.
#[test]
#[rustfmt::skip]
fn these_writes_run_as_written_9854() -> Result<()> {
    check(JSON, DOC, &[
        ("select(line == 1).x = 9 | .x", "9"),
        (".a[] | del(select(line == 5))", "1\n2\n3"),
        (r#".s[] | select(line == 9).n = "z" | line"#, "7\n9"),
        (r#".s[] | select(.n == "b").n = "z""#, "{\"n\":\"a\",\"v\":{\"p\":1,\"q\":[1,2]}}\n{\"n\":\"z\",\"v\":{\"p\":2,\"q\":[3,4]}}"),
    ])
}

/// The items that are not written keep their comments, as the written ones do.
#[test]
#[rustfmt::skip]
fn such_a_write_keeps_comments_9854() -> Result<()> {
    check(&[], COMMENTS, &[
        (r#"with(.t[]; select(line == 12) = "z")"#, "# top\nx: 1 # cx\ns:\n  # hn\n  - n: a # na\n    v: 1 # va\n  # hm\n  - n: 'b' # nb\n    v: 2 # vb\nt:\n  - one # c1\n  # tw\n  - \"z\" # c2"),
        (r#"with(.s[]; select(key == 1).n = "z")"#, "# top\nx: 1 # cx\ns:\n  # hn\n  - n: a # na\n    v: 1 # va\n  # hm\n  - n: 'z' # nb\n    v: 2 # vb\nt:\n  - one # c1\n  # tw\n  - \"two\" # c2"),
        ("with(.s[]; select(key == 0) = 3)", "# top\nx: 1 # cx\ns:\n  # hn\n  - 3\n  # hm\n  - n: 'b' # nb\n    v: 2 # vb\nt:\n  - one # c1\n  # tw\n  - \"two\" # c2"),
        (r#".t[] |= (select(key == 0) = "z")"#, "# top\nx: 1 # cx\ns:\n  # hn\n  - n: a # na\n    v: 1 # va\n  # hm\n  - n: 'b' # nb\n    v: 2 # vb\nt:\n  - z # c1\n  # tw\n  - \"two\" # c2"),
    ])
}

/// A line counts from the start of the input, whatever the document.
#[test]
#[rustfmt::skip]
fn each_document_has_its_own_lines_9854() -> Result<()> {
    check(JSON, TWO_DOCUMENTS, &[
        (".a[] | select(line == 5) = 9", "1\n9\n2"),
        ("with(.a[]; select(line == 1) = 9)", "{\"a\":[9],\"b\":1}\n{\"a\":[1,2]}"),
    ])
}

/// Every line of JSON input is `0` in yq too.
#[test]
#[rustfmt::skip]
fn json_input_has_no_lines_9854() -> Result<()> {
    check(&["-p=json", "-o=json", "-I=0"], "{\"a\": [1,\n2],\n\"b\": 3}\n", &[
        (".a[] | select(line == 0) = 9", "9\n9"),
        (".a[] | select(line == 2) = 9", "1\n2"),
        ("with(.a[]; select(key == 1) = 9)", r#"{"a":[1,9],"b":3}"#),
    ])
}

/// Every line of TOML input is `0` in yq.
#[test]
#[rustfmt::skip]
fn toml_input_has_no_lines_9854() -> Result<()> {
    check(&["-p=toml", "-o=json", "-I=0"], "s = [1, 2]\n", &[
        (".s[] | select(line == 0) = 9", "9\n9"),
        ("with(.s[]; select(line == 0) = 9)", r#"{"s":[9,9]}"#),
        (".s[] | select(key == 1) = 9", "1\n9"),
        ("with(.s[]; select(key == 1) = 9)", r#"{"s":[1,9]}"#),
    ])
}

/// The write that ends a chain selects by the item's own line, also behind a step and after a write
/// that is itself such a one.
#[test]
#[rustfmt::skip]
fn the_last_of_a_chain_of_writes_selects_by_its_line_9854() -> Result<()> {
    check(JSON, DOC, &[
        (".a[] | select(line < 9) = 6 | select(line > 4) = 8", "6\n6\n8"),
        (".a[] | select(line == 9) = 6 | select(line == 4) = 8", "1\n8\n3"),
        (".x = 5 | .a[] | select(line < 9) += 1 | select(line == 4) = 8", "2\n8\n4"),
        (".s[] | select(line != 1).n = 6 | .v | select(line == 10).p = 5", "{\"p\":1,\"q\":[1,2]}\n{\"p\":5,\"q\":[3,4]}"),
        (".a[] | select(line == 4) = 6 | select(key == 2) = 8", "1\n6\n8"),
        ("[.a[] | select(line < 9) = 6 | select(line > 4) = 8]", "[6,6,8]"),
    ])
}
