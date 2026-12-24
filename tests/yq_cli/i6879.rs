//! A whole-document write reads the document the presentation snapshot already holds (#6879).
//!
//! Outputs are from yq v4.53.3. `PLAIN` is a document the evaluator shares with the snapshot,
//! `SPELLED` one it reads for itself.

use crate::run_yq_stdin;
use anyhow::Result;

const PLAIN: &str = "users:\n  - name: ann # first\n    age: 31\n    score: 1.50\n    \
                     tags: [a, \"b\"]\n  - name: \"bob\"\n    age: 7\n    ok: true\n    \
                     big: 9007199254740993\n";
const SPELLED: &str = "a: ~\nb: 0x1f\nc: !!str 5\n1: one\nd: .inf\ne: \"x\"\n";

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
