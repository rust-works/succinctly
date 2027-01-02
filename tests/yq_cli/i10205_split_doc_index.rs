//! #10205: `split_doc` gives each result a document number, which `di` in a `--split-exp` name reads.
//! It stayed the input document's, so the files of one document overwrote each other.

use std::process::{Command, Stdio};

use anyhow::Result;

const FILES: &[(&str, &str)] = &[
    ("s.yml", "- 7\n- 8\n"),
    ("m.yml", "a: 1\nb: 2\n"),
    ("c.yml", "# h\n- {a: 1}\n# c\n- {a: 2} # l\n"),
    ("j.json", "[1,2]"),
    ("d.yml", "7\n---\n8\n"),
    ("b.yml", "[]\n---\n[9]\n"),
    ("two.yml", "- 1\n- 2\n---\n- 3\n- 4\n"),
];

/// `(flags, filter, input files, files written with their contents)`.
type Row = (
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, &'static str)],
);

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = Vec::new();
    for (flags, filter, inputs, expected) in rows {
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
        if !same || !output.status.success() {
            wrong.push(format!(
                "{flags:?} {filter} {inputs:?}\n  want: {expected:?}\n  ours: {written:?} {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

/// Every row was captured from yq v4.53.3.
#[test]
fn split_doc_numbers_the_results_a_split_name_reads_10205() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[Row] = &[
        (&["--split-exp=\"d\" + (di | tostring)"], ".[] | split_doc", &["s.yml"], &[("d0.yml", "7\n"), ("d1.yml", "---\n8\n")]),
        (&["--split-exp=di"], ".[] | split_doc", &["c.yml"], &[("0.yml", "{a: 1}\n"), ("1.yml", "---\n# c\n{a: 2} # l\n")]),
        (&["--split-exp=.a | di"], ".[] | split_doc", &["c.yml"], &[("0.yml", "{a: 1}\n"), ("1.yml", "---\n# c\n{a: 2} # l\n")]),
        (&["--split-exp=di", "-o=props"], ".[] | split_doc", &["c.yml"], &[("0.properties", "a = 1\n"), ("1.properties", "a = 2\n")]),
        (&["--split-exp=di", "-o=json"], ".[] | split_doc", &["s.yml"], &[("0.json", "7\n"), ("1.json", "8\n")]),
        (&["--split-exp=line + \"-\" + di"], ".[] | split_doc", &["j.json"], &[("0-0.json", "1\n"), ("0-1.json", "2\n")]),
        (&["--split-exp=di"], "(1, 2) | split_doc", &["m.yml"], &[("0.yml", "1\n"), ("1.yml", "---\n2\n")]),
        (&["--split-exp=di", "-o=json"], "(.a, .b) | (. | splitDoc)", &["m.yml"], &[("0.json", "1\n"), ("1.json", "2\n")]),
        // One count over every document.
        (&["ea", "--split-exp=di"], "split_doc", &["m.yml", "d.yml"], &[("0.yml", "a: 1\nb: 2\n"), ("1.yml", "---\n7\n"), ("2.yml", "---\n8\n")]),
        (&["ea", "--split-exp=di"], "(1, 2) | split_doc", &["s.yml", "m.yml"], &[("0.yml", "1\n"), ("1.yml", "---\n1\n"), ("2.yml", "---\n2\n"), ("3.yml", "---\n2\n")]),
        (&["ea", "--split-exp=di + \"-\" + filename + \"X\""], ".[] | split_doc", &["m.yml"], &[("0-X.yml", "1\n"), ("1-X.yml", "---\n2\n")]),
        (&["ea", "--split-exp=line + \"-\" + di"], ".[] | split_doc", &["j.json"], &[("0-0.json", "1\n"), ("0-1.json", "2\n")]),
        // The body of an `as` and a branch of a comma count on their own.
        (&["--split-exp=di", "-o=json"], ".[] as $x | $x | split_doc", &["m.yml"], &[("0.json", "2\n")]),
        (&["--split-exp=di", "-o=json"], ".a, .b | split_doc", &["m.yml"], &[("0.json", "2\n")]),
    ];
    check(rows)
}

/// Over several documents or files yq counts from 0 in each, so its last document replaces the files
/// of the others: `split_doc` over `d.yml` leaves `8` in `0.yml` and nothing else. The input
/// document's number is kept here, so no file it tells apart is lost: numbering `s.yml` and not
/// `b.yml` would write `9` over `8`.
#[test]
fn split_doc_keeps_a_file_for_each_input_document_10205() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[Row] = &[
        (&["--split-exp=di"], "split_doc", &["d.yml"], &[("0.yml", "7\n"), ("1.yml", "---\n8\n")]),
        (&["--split-exp=di"], ".[] | split_doc", &["s.yml", "b.yml"], &[("0.yml", "---\n8\n"), ("1.yml", "---\n9\n")]),
        (&["--split-exp=di"], ".[] | split_doc", &["m.yml", "s.yml"], &[("0.yml", "---\n8\n")]),
        (&["--split-exp=di"], ".[] | split_doc", &["two.yml", "s.yml"], &[("0.yml", "---\n8\n"), ("1.yml", "---\n4\n")]),
    ];
    check(rows)
}
