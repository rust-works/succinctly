//! #3563/#4111: every non-root `!!null`-tagged container drops its content on reads as well as
//! writes. Expected outputs are captured live from yq v4.53.3 except the outer-alias safety row
//! and `--slurp` (a succinctly extension) noted inline.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

const J: &[&str] = &["-o=json", "-I=0"];

#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    // Default YAML, `-P`, `-o=json`, and direct field extraction (#4111).
    ("a: !!null {b: 1}\n", ".", &[], "a: !!null\n"),
    ("a: !!null {b: 1}\n", ".", &["-P"], "a:\n"),
    ("a: !!null {b: 1}\n", ".", J, "{\"a\":null}\n"),
    ("a: !!null {b: 1}\n", ".a", &[], "\n"),
    ("a: !!null {b: 1}\n", ".a", &["-P"], "\n"),
    ("a: !!null {b: 1}\n", ".a", J, "null\n"),
    ("a: !!null [1]\n", ".", &[], "a: !!null\n"),
    ("a: !!null [1]\n", ".", &["-P"], "a:\n"),
    ("a: !!null [1]\n", ".a", &[], "\n"),
    ("a: !!null\n  b: 1\n  d: 2\nz: 9\n", ".", &[], "a: !!null\nz: 9\n"),
    ("a: !!null\n  - 1\n  - 2\nz: 9\n", ".", &["-P"], "a:\nz: 9\n"),
    ("l: [!!null {b: 1}, 9]\n", ".", &[], "l: [!!null '', 9]\n"),
    ("l: [!!null {b: 1}, 9]\n", ".", &["-P"], "l:\n  -\n  - 9\n"),
    ("a: {b: !!null {c: 1}}\n", ".", &[], "a: {b: !!null ''}\n"),
    // Verbatim and `%TAG`-resolved null tags.
    ("a: !<tag:yaml.org,2002:null> {b: 1}\n", ".", &[], "a: !!null\n"),
    ("a: !<tag:yaml.org,2002:null> {b: 1}\n", ".", &["-P"], "a:\n"),
    ("%TAG !t! tag:yaml.org,2002:\n---\na: !t!null {b: 1}\n", ".", &[], "a: !!null\n"),
    ("%TAG !t! tag:yaml.org,2002:\n---\na: !t!null {b: 1}\n", ".a == null", &[], "true\n"),
    // Comments on other lines keep bare `!!null` (not `!!null null`).
    ("# top\na: !!null {b: 1}\n# hz\nz: 9\n", ".", &[], "# top\na: !!null\n# hz\nz: 9\n"),
    ("# top\na: !!null {b: 1}\n# hz\nz: 9\n", ".", &["-P"], "# top\na:\n# hz\nz: 9\n"),
    ("# top\na: !!null {b: 1}\n# hz\nz: 9\n", ".z = 1", &[], "# top\na: !!null\n# hz\nz: 1\n"),
    // Equality, `to_json`, recursive descent (`..`, `...`), and metadata reads.
    ("a: !!null {b: 1}\n", ".a == null", &[], "true\n"),
    ("a: !!null {b: 1}\n", ".a != null", &[], "false\n"),
    ("a: !!null {b: 1}\n", ".a == {}", &[], "false\n"),
    ("a: !!null {b: 1}\n", ".a == .missing", &[], "true\n"),
    ("a: !!null {b: 1}\n", ".a | to_json", &[], "null\n\n"),
    ("a: !!null {b: 1}\n", ". | to_json", &[], "{\n  \"a\": null\n}\n\n"),
    ("a: !!null {b: 1}\n", "[..]", J, "[{\"a\":null},null]\n"),
    ("a: !!null {b: 1}\n", "[.. | kind]", J, "[\"map\",\"scalar\"]\n"),
    ("a: !!null {b: 1}\n", "[.. | tag]", J, "[\"!!map\",\"!!null\"]\n"),
    ("a: !!null {b: 1}\n", "[.. | path]", J, "[[],[\"a\"]]\n"),
    ("a: !!null {b: 1}\n", "[.. | line]", J, "[1,1]\n"),
    ("a: !!null {b: 1}\n", "[...]", J, "[{\"a\":null},\"a\",null]\n"),
    ("a: !!null {b: 1}\n", "[... | key]", J, "[\"a\"]\n"),
    // Bindings, `with_entries`, `map_values`, array concatenation, and copied truthiness.
    ("a: !!null {b: 1}\n", ".a as $x | $x | length", &[], "0\n"),
    ("a: !!null {b: 1}\n", ".a as $x | $x.b", &[], "null\n"),
    ("a: !!null {b: 1}\n", "with_entries(.value |= length)", J, "{\"a\":0}\n"),
    ("a: !!null {b: 1}\n", "map_values(length)", J, "{\"a\":0}\n"),
    ("a: !!null [1]\nb: [2]\n", ".b[0:] + .a", J, "[2]\n"),
    ("a: !!null [1]\n", "[.a] | any", &[], "false\n"),
    ("a: !!null {b: 1}\n", "{\"k\": .a} | .k and true", &[], "false\n"),
    // `line`/`column` preservation, anchors/aliases, multi-doc, `--eval-all`, `--slurp`, `from_yaml`.
    ("a: !!null\n  b: 1\n  c: 2\nz: 9\n", "[.a | line, .a | column, .z | line, .z | column]", J, "[1,4,4,4]\n"),
    ("l: [!!null {b: 1}, 9]\n", "[.l[0] | line, .l[0] | column, .l[1] | line, .l[1] | column]", J, "[1,5,1,20]\n"),
    ("a: &x !!null {b: 1}\ny: *x\n", ".", &[], "a: &x !!null\ny: *x\n"),
    ("a: &x !!null {b: 1}\ny: *x\n", "[.a | anchor, .y | kind, .y | length]", J, "[\"x\",\"alias\",0]\n"),
    // Permitted divergence: inner `&x` aliased outside stays intact so output remains readable YAML.
    ("a: !!null {b: &x 1}\ny: *x\n", ".", &[], "a: !!null {b: &x 1}\ny: *x\n"),
    ("a: !!null {b: 1}\n---\nb: !!null [2]\n", ".", &[], "a: !!null\n---\nb: !!null\n"),
    ("a: !!null {b: 1}\n---\nb: !!null [2]\n", "[..]", J, "[{\"a\":null},null]\n[{\"b\":null},null]\n"),
    ("a: !!null {b: 1}\n---\na: !!null [2]\n", ".", &["--eval-all"], "a: !!null\n---\na: !!null\n"),
    ("a: !!null {b: 1}\n---\na: !!null [2]\n", "[.a == null]", &["--eval-all", "-o=json", "-I=0"], "[true,true]\n"),
    // `--slurp` (succinctly extension): both M2 streaming (`.`) and DOM (`map(...)`) strip containers.
    ("a: !!null {b: 1}\n---\nb: !!null [2]\n", ".", &["--slurp", "-o=json", "-I=0"], "[{\"a\":null},{\"b\":null}]\n"),
    ("a: !!null {b: 1}\n---\na: !!null [2]\n", "map(.a == null)", &["--slurp", "-o=json", "-I=0"], "[true,true]\n"),
    ("\"a: !!null {b: 1}\"\n", "from_yaml", &[], "a: !!null\n"),
    ("\"a: !!null {b: 1}\"\n", "from_yaml | .a == null", &[], "true\n"),
    ("\"a: !!null {b: 1}\"\n", "from_yaml | [..]", J, "[{\"a\":null},null]\n"),
    ("\"b: !!null [9223372036854775808]\"\n", "from_yaml", J, "{\"b\":null}\n"),
    ("\"!!null {b: 1}\"\n", "from_yaml | .b", &[], "1\n"),
    // Root `!!null` container keeps its members.
    ("!!null {b: 1}\n", ".", &[], "!!null {b: 1}\n"),
    ("!!null {b: 1}\n", ".b", &[], "1\n"),
    ("!!null [1, 2]\n", ".[0]", &[], "1\n"),
];

#[test]
fn test_3563_non_root_null_containers_on_reads() -> Result<()> {
    for &(input, filter, args, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{args:?} {filter} on {input:?}"
        );
    }
    let (out, code) = run_yq_stdin(".a", "a: !!null {b: 1}\n", &["-e"])?;
    assert_eq!((out.as_str(), code), ("\n", 1));

    let dir = TempDir::new()?;
    let f = dir.path().join("f.yaml");
    std::fs::write(&f, "a: !!null {b: 1}\nz: 9\n")?;
    let p = f.to_str().unwrap().replace('\\', "/");
    let (out, code) = run_yq_stdin(&format!(r#"load("{p}")"#), "", &["-n"])?;
    assert_eq!((out.as_str(), code), ("a: !!null\nz: 9\n", 0));
    let (out, code) = run_yq_stdin(
        &format!(r#"load("{p}") | [.a == null, ..]"#),
        "",
        &["-n", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (out.as_str(), code),
        ("[true,{\"a\":null,\"z\":9},null,9]\n", 0)
    );
    let (out, err, code) = run_yq_files(".", &[&f], &["-i"])?;
    assert_eq!((out.as_str(), err.as_str(), code), ("", "", 0));
    assert_eq!(std::fs::read_to_string(&f)?, "a: !!null\nz: 9\n");
    Ok(())
}
