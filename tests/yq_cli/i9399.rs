//! #9399: `--eval-all` takes `--split-exp`, as yq's `ea -s` does: one file per result of the one
//! evaluation. The results of both `ea` and a plain run are separated as yq's printer separates
//! them, by each one's document and file; `di`, `fi` and `filename` in the name expression read the
//! result's own; and a document that opens with `---` has no second one written above it.
//! Every row was captured from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;

const FILES: &[(&str, &str)] = &[
    ("a.yaml", "# h\na: x # c\nb: &q 1\nc: *q\n"),
    ("b.yaml", "---\na: y\n---\na: z\n"),
    ("l.yaml", "a: x\nl: [1, 2]\n---\na: w\nl: [3, 4]\n"),
    ("m.yaml", "a: v\nl: [5]\n"),
];

/// `(flags, filter, input files, exit code, files written with their contents)`.
type Row = (
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
    i32,
    &'static [(&'static str, &'static str)],
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (&["ea", "--split-exp=.a"], ".", &["a.yaml", "b.yaml"], 0, &[("x.yml", "# h\na: x # c\nb: &q 1\nc: *q\n"), ("y.yml", "---\na: y\n"), ("z.yml", "---\na: z\n")]),
    (&["ea", "--split-exp=$index"], ".a = \"n\"", &["a.yaml", "b.yaml"], 0, &[("0.yml", "# h\na: n # c\nb: &q 1\nc: *q\n"), ("1.yml", "---\na: n\n"), ("2.yml", "---\na: n\n")]),
    (&["ea", "--split-exp=\"f\" + $index"], ".l[], .a", &["l.yaml"], 0, &[("f0.yml", "1\n"), ("f1.yml", "2\n"), ("f2.yml", "---\n3\n"), ("f3.yml", "4\n"), ("f4.yml", "---\nx\n"), ("f5.yml", "---\nw\n")]),
    (&["ea", "--split-exp=\"f\" + $index"], ".l[] | {\"a\": .}", &["m.yaml", "l.yaml"], 0, &[("f0.yml", "a: 5\n"), ("f1.yml", "---\na: 1\n"), ("f2.yml", "---\na: 2\n"), ("f3.yml", "---\na: 3\n"), ("f4.yml", "---\na: 4\n")]),
    (&["ea", "--split-exp=\"f\" + $index"], "[.a]", &["a.yaml", "b.yaml"], 0, &[("f0.yml", "- x # c\n- y\n- z\n")]),
    // A built value has no file: its name is empty, and neither input is written over.
    (&["--split-exp=filename"], "[.a]", &["a.yaml", "m.yaml"], 0, &[(".yml", "- v\n")]),
    (&["ea", "--split-exp=filename"], "[.a]", &["a.yaml", "m.yaml"], 0, &[(".yml", "- x # c\n- v\n")]),
    (&["ea", "--split-exp=.a", "-o=json", "-I=0"], ". as $i ireduce ({}; . * $i)", &["a.yaml", "b.yaml"], 0, &[("z.json", "{\"a\":\"z\",\"b\":1,\"c\":1}\n")]),
    (&["ea", "--split-exp=\"f\" + $index"], ".l[] | split_doc", &["l.yaml"], 0, &[("f0.yml", "1\n"), ("f1.yml", "---\n2\n"), ("f2.yml", "---\n3\n"), ("f3.yml", "---\n4\n")]),
    (&["ea", "--split-exp=\"f\" + $index"], "1, 2", &["l.yaml"], 0, &[("f0.yml", "1\n"), ("f1.yml", "1\n"), ("f2.yml", "2\n"), ("f3.yml", "2\n")]),
    (&["ea", "--split-exp=fi + \"-\" + di"], ".", &["a.yaml", "b.yaml"], 0, &[("0-0.yml", "# h\na: x # c\nb: &q 1\nc: *q\n"), ("1-0.yml", "---\na: y\n"), ("1-1.yml", "---\na: z\n")]),
    (&["ea", "--split-exp=fi + \"-\" + di"], "[.a]", &["b.yaml", "l.yaml"], 0, &[("0-0.yml", "- y\n- z\n- x\n- w\n")]),
    (&["ea", "--split-exp=filename + \"X\""], ".l", &["l.yaml", "m.yaml"], 0, &[("l.yamlX", "---\n[3, 4]\n"), ("m.yamlX", "---\n[5]\n")]),
    (&["ea", "--split-exp=di", "-o=json", "-I=0"], ".l", &["l.yaml"], 0, &[("0.json", "[1,2]\n"), ("1.json", "[3,4]\n")]),
    (&["ea", "--split-exp=$index", "-o=csv"], ".l", &["l.yaml"], 0, &[("0.yml", "1,2\n"), ("1.yml", "3,4\n")]),
    (&["ea", "--split-exp=\"f\" + $index", "-N"], ".", &["b.yaml"], 0, &[("f0.yml", "a: y\n"), ("f1.yml", "a: z\n")]),
    (&["ea", "--split-exp=$index"], ".a, error(\"no\")", &["a.yaml"], 1, &[]),
    (&["ea", "--split-exp=.a"], ".", &["a.yaml", "no.yaml"], 1, &[]),
    (&["ea", "--split-exp=$index", "-e"], ".zz", &["a.yaml"], 1, &[("0.yml", "null\n")]),
    (&["ea", "--split-exp=$index"], "select(false)", &["a.yaml"], 0, &[]),
    (&["ea", "--split-exp=error(\"no\")"], ".", &["l.yaml"], 1, &[]),
    (&["--split-exp=.a"], ".", &["a.yaml", "b.yaml"], 0, &[("x.yml", "# h\na: x # c\nb: &q 1\nc: *q\n"), ("y.yml", "---\na: y\n"), ("z.yml", "---\na: z\n")]),
    (&["--split-exp=\"f\" + $index"], ".l[], .a", &["m.yaml", "l.yaml"], 0, &[("f0.yml", "5\n"), ("f1.yml", "v\n"), ("f2.yml", "---\n1\n"), ("f3.yml", "---\n2\n"), ("f4.yml", "---\nx\n"), ("f5.yml", "---\n3\n"), ("f6.yml", "---\n4\n"), ("f7.yml", "---\nw\n")]),
    (&["--split-exp=\"f\" + $index"], ".l[] | {\"a\": .}", &["m.yaml", "l.yaml"], 0, &[("f0.yml", "a: 5\n"), ("f1.yml", "---\na: 1\n"), ("f2.yml", "---\na: 2\n"), ("f3.yml", "---\na: 3\n"), ("f4.yml", "---\na: 4\n")]),
    (&["--split-exp=\"f\" + $index"], ".l[] | split_doc", &["l.yaml"], 0, &[("f0.yml", "1\n"), ("f1.yml", "---\n2\n"), ("f2.yml", "---\n3\n"), ("f3.yml", "---\n4\n")]),
    (&["--split-exp=fi + \"-\" + di"], ".", &["a.yaml", "b.yaml"], 0, &[("0-0.yml", "# h\na: x # c\nb: &q 1\nc: *q\n"), ("1-0.yml", "---\na: y\n"), ("1-1.yml", "---\na: z\n")]),
    (&["--split-exp=fi + \"-\" + di", "-o=json", "-I=0"], ".l[]", &["l.yaml"], 0, &[("0-0.json", "2\n"), ("0-1.json", "4\n")]),
    (&["--split-exp=fi + \"-\" + di"], "[.a]", &["b.yaml", "l.yaml"], 0, &[("0-0.yml", "- w\n")]),
    // #9511: an alias in the name's `+`, after the JSON encoder or the name's own write replaced it.
    (&["--split-exp=\"x\" + .", "-o=json"], ".c", &["a.yaml"], 0, &[("x1.json", "1\n")]),
    (&["--split-exp=select(.c = 1) | .a + .c", "-o=json", "-I=0"], ".", &["a.yaml"], 0, &[("x1.json", "{\"a\":\"x\",\"b\":1,\"c\":1}\n")]),
];

#[test]
fn every_result_is_written_to_the_file_yq_writes_9399() -> Result<()> {
    let mut wrong = Vec::new();
    for (flags, filter, inputs, code, expected) in ROWS {
        let dir = tempfile::tempdir()?;
        for (name, text) in FILES.iter().filter(|(name, _)| inputs.contains(name)) {
            std::fs::write(dir.path().join(name), text)?;
        }
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .arg("yq")
            .args(*flags)
            .arg(filter)
            .args(*inputs)
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()?;
        let mut written = Vec::new();
        for entry in std::fs::read_dir(dir.path())? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if !inputs.contains(&name.as_str()) {
                let text = std::fs::read_to_string(dir.path().join(&name))?;
                written.push((name, text));
            }
        }
        written.sort();
        let same = written.len() == expected.len()
            && written
                .iter()
                .zip(*expected)
                .all(|((name, text), want)| (name.as_str(), text.as_str()) == *want);
        if !same || output.status.code() != Some(*code) || !output.stdout.is_empty() {
            wrong.push(format!(
                "{flags:?} {filter} {inputs:?}\n  yq:   {code} {expected:?}\n  ours: {:?} {written:?} {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
