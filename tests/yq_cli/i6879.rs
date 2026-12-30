//! A whole-document write reads the document the presentation snapshot already holds (#6879).
//!
//! Outputs are from yq v4.53.3. `PLAIN` is a document the evaluator shares with the snapshot,
//! `SPELLED` one it reads back for itself (its float `.5`), as it does `ALIASED` and `MERGED`, and
//! `SHARED` and `TYPED` ones whose spelled scalars and typed keys do not keep them from being shared.

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};
use anyhow::Result;

const PLAIN: &str = "users:\n  - name: ann # first\n    age: 31\n    score: 1.50\n    \
                     tags: [a, \"b\"]\n  - name: \"bob\"\n    age: 7\n    ok: true\n    \
                     big: 9007199254740993\n";
const SPELLED: &str = "a: ~\nb: 0x1f\nc: !!str 5\n1: one\nd: .inf\ne: \"x\"\nh: .5\n";
const SHARED: &str = "a: ~\nb:\nmode: 0644\nusers:\n  - name: ann # first\n    note: Null\n    \
                      gone:\n    ok: True\n    hex: 0x1F\n  - name: \"bob\"\n    \
                      tags: [~, NULL, FALSE, 0o17]\n    \
                      m: {k: ~, l: False, i: -.INF, n: .NaN}\n    age:\n";
const TYPED: &str = "paths:\n  /users:\n    200:\n      text: ok # fine\n    \
                     \"404\": {text: gone}\nports: {80: web, \"443\": tls, 1.5: x}\n\
                     true: on\n~: nil\n\"null\": quoted\n0x1F: hex\n";
const ALIASED: &str =
    "base: &b\n  p: 1 # first\n  q: .5\n  \"200\": True\nuse: *b\nlist:\n  - *b\n  \
                       - {n: 08}\n!!int 7: seven\nname: ann\n";
const MERGED: &str = "base: &b {p: 1, q: .5}\nsvc:\n  !!merge <<: *b\n  own: +2.0\nname: ann\n";

fn check(doc: &str, rows: &[(&str, String)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want.as_str(), 0), "{filter}");
    }
    Ok(())
}

#[test]
fn a_write_to_a_plain_document_keeps_every_other_node_6879() -> Result<()> {
    let bob = "  - name: \"bob\"\n    age: 7\n    ok: true\n    big: 9007199254740993\n";
    check(
        PLAIN,
        &[
            (".zzz = 1", format!("{PLAIN}zzz: 1\n")),
            (".x = 1 | .y = 2", format!("{PLAIN}x: 1\ny: 2\n")),
            (".users[0].age += 1", PLAIN.replace("31", "32")),
            (
                ".users[].name |= upcase",
                PLAIN.replace("ann", "ANN").replace("bob", "BOB"),
            ),
            ("del(.users[0])", format!("users:\n{bob}")),
            (
                ".copy = .users[1]",
                format!(
                    "{PLAIN}copy:\n  name: \"bob\"\n  age: 7\n  ok: true\n  big: 9007199254740993\n"
                ),
            ),
            // The right side reads integers and floats out of the shared document.
            (
                ".users[1].age = .users[0].age * 2",
                PLAIN.replace("age: 7", "age: 62"),
            ),
            (
                ".users[0].score = .users[0].score + 1",
                PLAIN.replace("1.50", "2.5"),
            ),
        ],
    )
}

#[test]
fn a_write_to_a_document_with_spelled_scalars_keeps_them_6879() -> Result<()> {
    check(
        SPELLED,
        &[
            (".zzz = 1", format!("{SPELLED}zzz: 1\n")),
            (".f = .b", format!("{SPELLED}f: 0x1f\n")),
            (".g = .d", format!("{SPELLED}g: .inf\n")),
            ("del(.a)", SPELLED.replace("a: ~\n", "")),
            (".e |= . + \"y\"", SPELLED.replace("e: \"x\"", "e: \"xy\"")),
        ],
    )
}

#[test]
fn a_write_to_a_shared_document_keeps_and_reads_its_spellings_6879() -> Result<()> {
    let ann = "  - name: ann # first\n    note: Null\n    gone:\n    ok: True\n    hex: 0x1F\n";
    let tags = "[~, NULL, FALSE, 0o17]";
    check(
        SHARED,
        &[
            (".zzz = 1", format!("{SHARED}zzz: 1\n")),
            ("del(.a)", SHARED.replace("a: ~\nb:", "b:")),
            ("del(.users[0])", SHARED.replace(ann, "")),
            (
                ".users[].name |= upcase",
                SHARED.replace("ann", "ANN").replace("bob", "BOB"),
            ),
            (".a = .b", SHARED.replace("a: ~\nb:", "a:\nb:")),
            (".a = .mode", SHARED.replace("a: ~\nb:", "a: 0644\nb:")),
            (".a |= tag", SHARED.replace("a: ~\nb:", "a: '!!null'\nb:")),
            (".mode |= . + 1", SHARED.replace("0644", "645")),
            (".users[0].hex += 1", SHARED.replace("0x1F", "0x20")),
            (
                ".users[0].hex |= to_string",
                SHARED.replace("0x1F", "\"0x1F\""),
            ),
            (".users[0].ok |= not", SHARED.replace("True", "false")),
            (
                ".users[0].gone.x = 1",
                SHARED.replace("gone:\n", "gone:\n      x: 1\n"),
            ),
            (
                ".users[1].tags |= reverse",
                SHARED.replace(tags, "[0o17, FALSE, NULL, ~]"),
            ),
            (
                ".users[1].m.i = .users[1].m.n",
                SHARED.replace("-.INF", ".NaN"),
            ),
            (
                "(.. | select(. == null)) = 0",
                SHARED
                    .replace("a: ~\nb:", "a: 0\nb: 0")
                    .replace("Null", "0")
                    .replace("gone:", "gone: 0")
                    .replace("[~, NULL", "[0, 0")
                    .replace("{k: ~", "{k: 0")
                    .replace("age:", "age: 0"),
            ),
        ],
    )
}

#[test]
fn a_write_to_a_document_with_typed_keys_keeps_their_types_6879() -> Result<()> {
    let ports = "{80: web, \"443\": tls, 1.5: x}";
    check(
        TYPED,
        &[
            (".zzz = 1", format!("{TYPED}zzz: 1\n")),
            (
                ".ports.a = 1 | .zzz = 1",
                format!("{}zzz: 1\n", TYPED.replace("1.5: x", "1.5: x, a: 1")),
            ),
            (
                "del(.ports)",
                TYPED.replace(&format!("ports: {ports}\n"), ""),
            ),
            (".ports[80] = \"w\"", TYPED.replace("web", "w")),
            (".ports[\"443\"] = \"w\"", TYPED.replace("tls", "w")),
            (
                ".ports[\"9\"] = \"w\"",
                TYPED.replace("1.5: x", "1.5: x, \"9\": w"),
            ),
            (".ports[9] = \"w\"", TYPED.replace("1.5: x", "1.5: x, 9: w")),
            ("del(.ports[\"443\"])", TYPED.replace("\"443\": tls, ", "")),
            (
                ".paths[\"/users\"][200].text |= upcase",
                TYPED.replace("ok #", "OK #"),
            ),
            (".t = .ports", format!("{TYPED}t: {ports}\n")),
            (
                ".t = (.[] | select(key == \"true\"))",
                format!("{TYPED}t: on\n"),
            ),
        ],
    )
}

/// A key that changes type and keeps its text is another key to the next stage.
#[test]
fn a_retyped_key_is_what_the_next_write_reads_6879() -> Result<()> {
    let doc = "1: one\nb: 2\nc: {2: x}\n";
    let quoted = doc.replace("1: one", "\"1\": one");
    check(
        doc,
        &[
            ("(.[1] | key) = \"1\"", quoted.clone()),
            (
                "(.[1] | key) = \"1\" | .zzz = 1",
                format!("{quoted}zzz: 1\n"),
            ),
            (
                "(.[1] | key) |= to_string | .b = 3",
                quoted.replace("b: 2", "b: 3"),
            ),
            (
                "(.[1] | key) = \"1\" | del(.b)",
                quoted.replace("b: 2\n", ""),
            ),
            (
                "(.c[] | key) = \"2\" | .zzz = 1",
                format!("{}zzz: 1\n", doc.replace("2: x", "\"2\": x")),
            ),
        ],
    )
}

#[test]
fn a_write_to_a_document_with_aliases_keeps_what_they_share_6879() -> Result<()> {
    let q = "  q: .5\n";
    check(
        ALIASED,
        &[
            (".zzz = 1", format!("{ALIASED}zzz: 1\n")),
            (".name |= upcase", ALIASED.replace("ann", "ANN")),
            ("del(.name)", ALIASED.replace("name: ann\n", "")),
            (".name = .use.q", ALIASED.replace("ann", ".5")),
            (".use.p = 9", ALIASED.replace("p: 1", "p: 9")),
            ("del(.use.q)", ALIASED.replace(q, "")),
            (
                "del(.use.q) | .list[0].p += 1",
                ALIASED.replace(q, "").replace("p: 1", "p: 2"),
            ),
            (
                ".list[].p += 1",
                ALIASED
                    .replace("p: 1", "p: 2")
                    .replace("n: 08", "n: 08, p: 1"),
            ),
            (
                ".use = .list[0] | .use.p = 9",
                ALIASED.replace("p: 1", "p: 9"),
            ),
        ],
    )?;
    check(
        MERGED,
        &[
            (".zzz = 1", format!("{MERGED}zzz: 1\n")),
            (".name |= upcase", MERGED.replace("ann", "ANN")),
            (".svc.p = 9", MERGED.replace("p: 1", "p: 9")),
            ("del(.svc.own)", MERGED.replace("  own: +2.0\n", "")),
        ],
    )
}

/// A slot rebound to a value equal to its anchor's is no alias any more: the `1` a filter wrote is
/// not the `1` that was read, which a document shared whole would not tell apart.
#[test]
fn a_slot_rebound_to_an_equal_value_is_written_alone_6879() -> Result<()> {
    check(
        "a: &x {p: 1}\nb: *x\n",
        &[
            (
                ".b = {\"p\": 1} | .b.p = 9",
                "a: &x {p: 1}\nb:\n  p: 9\n".to_string(),
            ),
            (".b.p = 1 | .a.p = 9", "a: &x {p: 9}\nb: *x\n".to_string()),
        ],
    )
}

/// Aliases nest past the limit where the text does not. yq has no such limit.
#[test]
fn a_write_to_a_document_too_deep_through_its_aliases_is_refused_once_6879() -> Result<()> {
    let (open, close) = ("[".repeat(100), "]".repeat(100));
    let doc = format!("a: &a {open}1{close}\nb: &b {open}*a {close}\nc: {open}*b {close}\nz: 0\n");
    for filter in [".z = 1", "del(.z)"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, &doc, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
        assert_eq!(
            err, "Error: nesting depth exceeds limit of 256\n",
            "{filter}"
        );
    }
    Ok(())
}
