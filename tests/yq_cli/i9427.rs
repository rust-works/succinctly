//! #9427: `--split-exp` position/comments & encoder comments (rows from yq v4.53.3; `.zz` ADR-0018).

use anyhow::Result;
use std::process::{Command, Stdio};
#[rustfmt::skip]
const FILES: &[(&str, &str)] = &[
    ("a.yaml", "# h\na: x # c\nl: [1, 2]\n"),
    ("b.yaml", "# h2\n---\na: y # c2\nb: 2\n"),
    ("c.yaml", "# doc head\n---\n# a head\na: x # a line\n# a foot\nb: 2\n"),
    ("d.yaml", "# h2\na: y # c2\n"),
    ("m.yaml", "# h1\na: x # c1\n---\n# h2\na: y # c2\n"),
    ("j.json", "{\"a\": \"x\", \"l\": [1, 2]}\n"),
];
#[rustfmt::skip]
type Row = (&'static [&'static str], &'static str, &'static [&'static str], i32, &'static [(&'static str, &'static str)]);
#[rustfmt::skip]
const ROWS: &[Row] = &[
    (&["--split-exp=key"], ".[]", &["a.yaml"], 0, &[("a.yml", "x\n"), ("l.yml", "[1, 2]\n")]),
    (&["--doc=0", "--split-exp=key"], ".[]", &["a.yaml"], 0, &[("a.yml", "x\n"), ("l.yml", "[1, 2]\n")]),
    (&["--split-exp=path | join(\"-\")"], ".l[]", &["a.yaml"], 0, &[("l-0.yml", "1\n"), ("l-1.yml", "2\n")]),
    (&["--split-exp=parent | .a + \"-\" + key"], ".[]", &["a.yaml"], 0, &[("x-.yml", "[1, 2]\n")]),
    (&["--split-exp=line + \"-\" + column"], ".[]", &["a.yaml"], 0, &[("1-4.yml", "x\n"), ("2-4.yml", "[1, 2]\n")]),
    (&["--split-exp=headComment"], ".", &["a.yaml"], 0, &[("h.yml", "# h\na: x # c\nl: [1, 2]\n")]),
    (&["--split-exp=lineComment"], ".a", &["a.yaml"], 0, &[("c.yml", "x\n")]),
    (&["--split-exp=select(key == \"a\") // error(\"boom\")"], ".[]", &["a.yaml"], 1, &[("x.yml", "x\n")]),
    (&["--split-exp=headComment"], ".a = \"z\"", &["a.yaml"], 0, &[("h.yml", "# h\na: z # c\nl: [1, 2]\n")]),
    (&["--split-exp=headComment"], ". head_comment = \"new\"", &["a.yaml"], 0, &[("new.yml", "# new\na: x # c\nl: [1, 2]\n")]),
    (&["--split-exp=.zz"], ".", &["a.yaml"], 0, &[("null.yml", "# h\na: x # c\nl: [1, 2]\n")]),
    (&["ea", "--split-exp=line + \"-\" + filename"], ".a", &["a.yaml", "b.yaml"], 0, &[("1-a.yaml", "x\n"), ("3-b.yaml", "---\ny\n")]),
    (&["ea", "--split-exp=line + \"-\" + filename + \"-\" + $index"], ".a, .b", &["a.yaml", "b.yaml"], 0, &[("0-a.yaml-2.yml", "null\n"), ("1-a.yaml-0.yml", "x\n"), ("3-b.yaml-1.yml", "---\ny\n"), ("4-b.yaml-3.yml", "---\n2\n")]),
    (&["ea", "--split-exp=lineComment + \"-\" + $index"], ".a, .a", &["m.yaml"], 0, &[("c1-0.yml", "x\n"), ("c1-2.yml", "---\nx\n"), ("c2-1.yml", "---\ny\n"), ("c2-3.yml", "---\ny\n")]),
    (&["ea", "--split-exp=key + \"-\" + $index"], ".a, .l", &["j.json"], 0, &[("a-0.json", "\"x\"\n"), ("l-1.json", "[\n  1,\n  2\n]\n")]),
    (&["ea", "--split-exp=line + \"-\" + $index"], ".a, .l", &["j.json"], 0, &[("0-0.json", "\"x\"\n"), ("0-1.json", "[\n  1,\n  2\n]\n")]),
    (&["ea", "--doc=0", "--split-exp=line + \"-\" + $index"], ".a, .l", &["j.json"], 0, &[("0-0.json", "\"x\"\n"), ("0-1.json", "[\n  1,\n  2\n]\n")]),
    (&["--split-exp=.a", "-o=props"], ".", &["c.yaml"], 0, &[("x.properties", "# doc head\n# a head\n# a line\na = x\n\n# a foot\nb = 2\n")]),
    (&["--split-exp=.a", "-o=kyaml"], ".", &["c.yaml"], 0, &[("x.yml", "# doc head\n---\n# a head\n{\n  a: \"x\", # a line\n  # a foot\n  b: 2,\n}\n")]),
    (&["--split-exp=.a", "-o=lua"], ".", &["c.yaml"], 0, &[("x.yml", "return {\n\t[\"a\"] = \"x\"; -- a line\n\t[\"b\"] = 2;\n};\n")]),
    (&["--split-exp=.a", "-o=toml"], ".", &["c.yaml"], 0, &[("x.yml", "a = \"x\"  # a line\nb = 2\n")]),
    (&["--split-exp=.a", "-o=xml"], ".", &["c.yaml"], 0, &[("x.yml", "<!-- doc head\n$yqDocSeparator$\na head -->\n<a>x<!-- a line --></a><!-- a foot -->\n\n<b>2</b>\n")]),
    (&["--split-exp=.a", "-o=props"], ".b = 3", &["c.yaml"], 0, &[("x.properties", "# doc head\n# a head\n# a line\na = x\n\n# a foot\nb = 3\n")]),
    (&["ea", "--split-exp=$index", "-o=kyaml"], ".a, .", &["a.yaml"], 0, &[("0.yml", "\"x\" # c\n"), ("1.yml", "# h\n{\n  a: \"x\", # c\n  l: [\n    1,\n    2,\n  ],\n}\n")]),
    (&["ea", "--split-exp=$index", "-o=props"], ". as $i ireduce ({}; . * $i)", &["a.yaml", "d.yaml"], 0, &[("0.properties", "# h\n# h2 c2\na = y\nl.0 = 1\nl.1 = 2\n")]),
    (&["--split-exp=.a", "-o=csv"], ".", &["a.yaml"], 1, &[("x.yml", "")]),
    (&["--split-exp=.a", "-o=csv"], ".a = \"z\"", &["a.yaml"], 1, &[("z.yml", "")]),
];

#[test]
fn split_exp_reads_position_and_keeps_encoder_comments_9427() -> Result<()> {
    for (flags, filter, inputs, code, expected) in ROWS {
        let dir = tempfile::tempdir()?;
        for (n, t) in FILES.iter().filter(|(n, _)| inputs.contains(n)) {
            std::fs::write(dir.path().join(n), t)?;
        }
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_succinctly"));
        cmd.arg("yq").args(*flags).arg(filter).args(*inputs);
        let out = cmd.current_dir(dir.path()).stdin(Stdio::null()).output()?;
        let mut got = Vec::new();
        for e in std::fs::read_dir(dir.path())? {
            let n = e?.file_name().to_string_lossy().into_owned();
            if !inputs.contains(&n.as_str()) {
                got.push((n.clone(), std::fs::read_to_string(dir.path().join(&n))?));
            }
        }
        got.sort();
        let refs: Vec<_> = got.iter().map(|(n, t)| (n.as_str(), t.as_str())).collect();
        assert_eq!(refs.as_slice(), *expected, "{flags:?} {filter}");
        let ok = (out.status.code(), out.stdout.is_empty());
        assert_eq!(ok, (Some(*code), true), "{flags:?} {filter}");
    }
    Ok(())
}
