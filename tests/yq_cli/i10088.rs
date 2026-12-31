//! #10088: `style`, `anchor`, `alias` and the comments were empty for each entry of a `with_entries`
//! in a `|=` or after a `del`, so a `select` by one of them emptied the mapping with exit
//! code 0. Every expected value was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = r#"r:
  a: x # keep
  "b": "y"
  # hd
  c: &k z
  m: {p: 'q', t: [1]} # mc
  n: 5
s:
  - 1 # one
  - "2"
  - 'x'
d: 1 # last
"#;

const ALIASED: &str = "r:\n  c: &k z\n  d: *k\n  e: \"k\"\no: 1\n";

fn check(doc: &str, args: &[&str], rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (code, out.trim_end()) != (0, *want) {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

const JSON: &[&str] = &["-o=json", "-I=0"];

#[test]
#[rustfmt::skip]
fn a_with_entries_in_an_update_reads_each_node_10088() -> Result<()> {
    check(DOC, JSON, &[
        (r#".r |= with_entries(select(.value | style == "double")) | .r"#, r#"{"b":"y"}"#),
        (r#".r |= with_entries(select(.value | style != "double")) | .r"#, r#"{"a":"x","c":"z","m":{"p":"q","t":[1]},"n":5}"#),
        (r#".r |= with_entries(select(.value | style == "")) | .r"#, r#"{"a":"x","c":"z","n":5}"#),
        (r#".r |= with_entries(select(.value | line_comment == "keep")) | .r"#, r#"{"a":"x"}"#),
        (r#".r |= with_entries(select(.value | line_comment != "")) | .r"#, r#"{"a":"x","m":{"p":"q","t":[1]}}"#),
        (r#".r |= with_entries(select(.value | anchor == "k")) | .r"#, r#"{"c":"z"}"#),
        (r#".r |= with_entries(select(.key | style == "double")) | .r"#, r#"{"b":"y"}"#),
        (r#".r |= with_entries(select(.key | head_comment == "hd")) | .r"#, r#"{"c":"z"}"#),
        (r#".r |= with_entries(select(.value.p | style == "single")) | .r"#, r#"{"m":{"p":"q","t":[1]}}"#),
        (r#".r |= with_entries(select(style == "")) | .r | length"#, "5"),
        (r#".r |= with_entries(select((.value | style) == "flow" or .key == "n")) | .r"#, r#"{"m":{"p":"q","t":[1]},"n":5}"#),
        (r#".r |= with_entries(select((.value | style) == "double" and (.value | line) == 3)) | .r"#, r#"{"b":"y"}"#),
        (".r |= with_entries(.value = (.value | style)) | .r", r#"{"a":"","b":"double","c":"","m":"flow","n":""}"#),
        (r#".r |= with_entries(.value = 9 | select(.value | style == "double")) | .r"#, "{}"),
        (r#".r.m |= with_entries(select(.value | style == "flow")) | .r.m"#, r#"{"t":[1]}"#),
        (r#".s |= with_entries(select(.value | style == "double")) | .s"#, r#"{"1":"2"}"#),
        (r#".s |= with_entries(select(.value | line_comment == "one")) | .s"#, r#"{"0":1}"#),
        (r#".s |= with_entries(select(.key | style == "")) | .s"#, r#"{"0":1,"1":"2","2":"x"}"#),
    ])
}

#[test]
#[rustfmt::skip]
fn a_with_entries_after_a_del_reads_each_node_10088() -> Result<()> {
    check(DOC, JSON, &[
        (r#"del(.s) | with_entries(select(.value | line_comment == "last"))"#, r#"{"d":1}"#),
        (r#"del(.r.n) | .r | with_entries(select(.value | style == "double"))"#, r#"{"b":"y"}"#),
        (r#"del(.r.n) | .r | with_entries(select(.value | line_comment == "keep"))"#, r#"{"a":"x"}"#),
        (r#"del(.r.n) | .r | with_entries(select(.value | anchor == "k"))"#, r#"{"c":"z"}"#),
        (r#"del(.r.n) | .r | with_entries(select(.key | style == "double"))"#, r#"{"b":"y"}"#),
        (r#"del(.r.n) | .r | with_entries(select(.key | head_comment == "hd"))"#, r#"{"c":"z"}"#),
        ("del(.r.n) | .r | with_entries(.value = (.value | style))", r#"{"a":"","b":"double","c":"","m":"flow"}"#),
        (r#"del(.s[0]) | .s | with_entries(select(.value | style == "single"))"#, r#"{"1":"x"}"#),
        (r#"del(.d) | .r |= with_entries(select(.value | style == "double")) | .r"#, r#"{"b":"y"}"#),
        (r#"del(.s[0]) | .s |= with_entries(select(.value | style == "single")) | .s"#, r#"{"1":"x"}"#),
        (r#"del(.r.n) | .r |= with_entries(select(.value | anchor == "k")) | .r"#, r#"{"c":"z"}"#),
        (r#"del(.r.n) | del(.s[0]) | .s |= with_entries(select(.value | style == "single")) | .s"#, r#"{"1":"x"}"#),
    ])
}

#[test]
#[rustfmt::skip]
fn a_with_entries_over_an_alias_reads_its_own_node_10088() -> Result<()> {
    check(ALIASED, JSON, &[
        (r#".r |= with_entries(select(.value | alias == "k")) | .r"#, r#"{"d":"z","e":"k"}"#),
        (r#".r |= with_entries(select(.value | anchor == "k")) | .r"#, r#"{"c":"z"}"#),
        (r#".r |= with_entries(select(.value | style == "double")) | .r"#, r#"{"e":"k"}"#),
        (r#"del(.o) | .r |= with_entries(select(.value | anchor == "k")) | .r"#, r#"{"c":"z"}"#),
    ])
}

/// The entries that stay keep their quotes and comments.
#[test]
fn the_entries_kept_in_an_update_print_as_written_10088() -> Result<()> {
    let doc = "r:\n  a: x # keep\n  b: \"y\"\n";
    check(
        doc,
        &[],
        &[
            (
                r#".r |= with_entries(select(.value | style == "double"))"#,
                "r:\n  b: \"y\"",
            ),
            (
                r#".r |= with_entries(select(.value | line_comment == "keep"))"#,
                "r:\n  a: x # keep",
            ),
        ],
    )
}

/// `b` took the key of `a`, whose comment is not its own: the entry is not taken for `a`'s node.
#[test]
fn an_entry_renamed_to_another_key_is_not_that_node_10088() -> Result<()> {
    let rename = r#".r |= with_entries(select(.key == "b") | .key = "a")"#;
    let keep = r#".r |= with_entries(select(.value | line_comment != "keep"))"#;
    let filter = format!("{rename} | {keep} | .r");
    check(DOC, JSON, &[(filter.as_str(), r#"{"a":"y"}"#)])
}

/// After a stage other than a `del` the entries still print as written.
#[test]
fn a_with_entries_after_a_pick_keeps_the_presentation_10088() -> Result<()> {
    let doc = "r:\n  a: x # keep\n  b: \"y\"\n  c: 1\n";
    let filter = r#".r | pick(["a", "b"]) | with_entries(select(.value | anchor == ""))"#;
    check(doc, &[], &[(filter, "a: x # keep\nb: \"y\"")])
}
