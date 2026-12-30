//! A whole-document write reads the document the presentation snapshot already holds (#6879).
//!
//! Outputs are from yq v4.53.3. `PLAIN` is a document the evaluator shares with the snapshot,
//! `SPELLED` one it reads for itself (its key `1`), and `SHARED` one whose spelled scalars do not keep it from
//! being shared.

use crate::run_yq_stdin;
use anyhow::Result;

const PLAIN: &str = "users:\n  - name: ann # first\n    age: 31\n    score: 1.50\n    \
                     tags: [a, \"b\"]\n  - name: \"bob\"\n    age: 7\n    ok: true\n    \
                     big: 9007199254740993\n";
const SPELLED: &str = "a: ~\nb: 0x1f\nc: !!str 5\n1: one\nd: .inf\ne: \"x\"\n";
const SHARED: &str = "a: ~\nb:\nmode: 0644\nusers:\n  - name: ann # first\n    note: Null\n    \
                      gone:\n    ok: True\n    hex: 0x1F\n  - name: \"bob\"\n    \
                      tags: [~, NULL, FALSE, 0o17]\n    \
                      m: {k: ~, l: False, i: -.INF, n: .NaN}\n    age:\n";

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
