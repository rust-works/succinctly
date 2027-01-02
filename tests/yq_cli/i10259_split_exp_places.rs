//! #10259: a `--split-exp` name that reads a place (`key`, `path`, `parent | key`) had none for a
//! result the filter wrote or for a missing key, so every such result went to the one file `.yml`.

use std::process::{Command, Stdio};

use anyhow::Result;

const FILES: &[(&str, &str)] = &[
    (
        "m.yml",
        "m:\n  x:\n    v: 1\n    w: [1, 2]\n  y:\n    v: 2\n    w: []\n",
    ),
    (
        "b.yml",
        "m:\n  x:\n    v: 1\n    w:\n      - 1\n      - 2\n  y:\n    v: 2\n    w: []\n",
    ),
    (
        "i.yml",
        "items:\n  - name: p\n    spec:\n      r: 1\n  - name: q\n",
    ),
    ("a.yml", "a: &a\n  v: 1\nm:\n  x: *a\n  z:\n    v: 3\n"),
    ("d.yml", "m:\n  x:\n    v: 1\n---\nm:\n  z:\n    v: 2\n"),
    ("j.json", r#"{"m":{"x":{"v":1},"y":{"v":2}}}"#),
];

/// `(flags, filter, input file, files written with their contents)`.
type Row = (
    &'static [&'static str],
    &'static str,
    &'static str,
    &'static [(&'static str, &'static str)],
);

/// Every row was captured from yq v4.53.3.
#[test]
fn split_exp_names_written_and_missing_nodes_by_their_place_10259() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[Row] = &[
        (&["--split-exp=key"], ".m[] | .v = 3", "m.yml", &[("x.yml", "v: 3\nw: [1, 2]\n"), ("y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | .v |= . + 1", "b.yml", &[("x.yml", "v: 2\nw:\n  - 1\n  - 2\n"), ("y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | .v += 5", "m.yml", &[("x.yml", "v: 6\nw: [1, 2]\n"), ("y.yml", "v: 7\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | del(.v)", "m.yml", &[("x.yml", "w: [1, 2]\n"), ("y.yml", "w: []\n")]),
        (&["--split-exp=key"], ".m[] | del(.w[] | select(. == 1))", "b.yml", &[("x.yml", "v: 1\nw:\n  - 2\n"), ("y.yml", "v: 2\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | .v style = \"double\"", "m.yml", &[("x.yml", "v: \"1\"\nw: [1, 2]\n"), ("y.yml", "v: \"2\"\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | .v line_comment = \"c\"", "m.yml", &[("x.yml", "v: 1 # c\nw: [1, 2]\n"), ("y.yml", "v: 2 # c\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | with(.v; . = 4)", "b.yml", &[("x.yml", "v: 4\nw:\n  - 1\n  - 2\n"), ("y.yml", "v: 4\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | with(.v; . = 4 | . style = \"double\")", "m.yml", &[("x.yml", "v: \"4\"\nw: [1, 2]\n"), ("y.yml", "v: \"4\"\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | . = 3", "m.yml", &[("x.yml", "3\n"), ("y.yml", "3\n")]),
        (&["--split-exp=key"], ".m[] | . |= .v", "m.yml", &[("x.yml", "1\n"), ("y.yml", "2\n")]),
        (&["--split-exp=key"], ".m[] | .v = .w[]", "b.yml", &[("x.yml", "v: 2\nw:\n  - 1\n  - 2\n"), ("y.yml", "v: 2\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | .v = 3 | .z = 4 | del(.w)", "m.yml", &[("x.yml", "v: 3\nz: 4\n"), ("y.yml", "v: 3\nz: 4\n")]),
        // yq passes a node with a parent on from `del(.)`.
        (&["--split-exp=key"], ".m[] | .v = 3 | del(.)", "m.yml", &[("x.yml", "v: 3\nw: [1, 2]\n"), ("y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=key"], ".m[] | select(.v == 2) | .v = 3", "m.yml", &[("y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=key"], ".m.x | (.v = 3)", "m.yml", &[("x.yml", "v: 3\nw: [1, 2]\n")]),
        (&["--split-exp=\"a_\" + key"], ".m[] | .v = 3", "m.yml", &[("a_x.yml", "v: 3\nw: [1, 2]\n"), ("a_y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=path | join(\"-\")"], ".m[] | .v = 3", "m.yml", &[("m-x.yml", "v: 3\nw: [1, 2]\n"), ("m-y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=path | .[-1]"], ".m[] | .v = 3", "m.yml", &[("x.yml", "v: 3\nw: [1, 2]\n"), ("y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=(parent | key) + \"_\" + key"], ".m[] | .v = 3", "m.yml", &[("m_x.yml", "v: 3\nw: [1, 2]\n"), ("m_y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=\"n\\(key)\""], ".m[] | .v = 3", "m.yml", &[("nx.yml", "v: 3\nw: [1, 2]\n"), ("ny.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=key | upcase"], ".m[] | .v = 3", "m.yml", &[("X.yml", "v: 3\nw: [1, 2]\n"), ("Y.yml", "v: 3\nw: []\n")]),
        (&["--split-exp=key", "-o=props"], ".m[] | .v = 3", "m.yml", &[("x.properties", "v = 3\nw.0 = 1\nw.1 = 2\n"), ("y.properties", "v = 3\n")]),
        (&["--split-exp=key", "-o=json"], ".m[] | .v = 3", "m.yml", &[("x.json", "{\n  \"v\": 3,\n  \"w\": [\n    1,\n    2\n  ]\n}\n"), ("y.json", "{\n  \"v\": 3,\n  \"w\": []\n}\n")]),
        (&["--split-exp=key"], ".items[] | .name = \"z\"", "i.yml", &[("0.yml", "name: z\nspec:\n  r: 1\n"), ("1.yml", "name: z\n")]),
        (&["--split-exp=parent | key"], ".items[].spec", "i.yml", &[("0.yml", "r: 1\n"), ("1.yml", "null\n")]),
        (&["--split-exp=path | join(\"-\")"], ".items[].spec", "i.yml", &[("items-0-spec.yml", "r: 1\n"), ("items-1-spec.yml", "null\n")]),
        (&["--split-exp=parent | .name"], ".items[].spec", "i.yml", &[("p.yml", "r: 1\n"), ("q.yml", "null\n")]),
        (&["--split-exp=(parent | key | tostring) + \"-\" + key"], ".items[].spec", "i.yml", &[("0-spec.yml", "r: 1\n"), ("1-spec.yml", "null\n")]),
        (&["--split-exp=parent | key", "-o=json"], ".items[].spec", "i.yml", &[("0.json", "{\n  \"r\": 1\n}\n"), ("1.json", "null\n")]),
        (&["--split-exp=parent | key"], ".items[].spec | .r = 3", "i.yml", &[("0.yml", "r: 3\n"), ("1.yml", "r: 3\n")]),
        (&["--split-exp=key"], ".m[] | . = 3", "a.yml", &[("x.yml", "3\n"), ("z.yml", "3\n")]),
        (&["--split-exp=key"], ".m[] | .v = 3", "d.yml", &[("x.yml", "v: 3\n"), ("z.yml", "---\nv: 3\n")]),
        (&["--split-exp=key", "-p=json", "-o=json"], ".m[] | .v = 3", "j.json", &[("x.json", "{\n  \"v\": 3\n}\n"), ("y.json", "{\n  \"v\": 3\n}\n")]),
        (&["--split-exp=path | join(\".\")"], ".m.x.v | . = 3", "m.yml", &[("m.x.v", "3\n")]),
        (&["--split-exp=.v"], ".m[] | .v = 3", "m.yml", &[("3.yml", "v: 3\nw: []\n")]),
    ];
    let mut wrong = Vec::new();
    for (flags, filter, input, expected) in rows {
        let dir = tempfile::tempdir()?;
        for (name, text) in FILES.iter().filter(|(name, _)| name == input) {
            std::fs::write(dir.path().join(name), text)?;
        }
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .arg("yq")
            .args(*flags)
            .args([filter, input])
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()?;
        let mut written = Vec::new();
        for entry in std::fs::read_dir(dir.path())? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if name != *input {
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
                "{flags:?} {filter} {input}\n  want: {expected:?}\n  ours: {written:?} {}",
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
