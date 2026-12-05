//! #8072: `succinctly jq`'s `load(file)` of a YAML file, pinned as it answered before jq mode's
//! evaluator over a YAML document was dropped from the binary (jq mode reads no YAML input of its
//! own, so `load` is the one route that reads a YAML file in jq mode). `load` is a succinctly
//! extension in jq mode (jq 1.7.1 answers `load/1 is not defined`), so each row is what
//! `succinctly jq` answered at 865c48371, the commit before the change: anchors and aliases
//! expanded, a merge key merged, tags resolved, comments dropped, several documents an array, a
//! scalar key spelled as written, and a complex key's display form refused where two collide.

use std::path::Path;

use anyhow::Result;

use crate::run_jq_full;

const ANCHORS: &str = "\
# a leading comment
base: &b {x: 1, y: [a, b]}   # trailing comment
copy: *b
merged:
  <<: *b
  y: 2
list: [*b, &s scalar, *s]
";

const TAGS: &str = "\
tagged: !!str 123
int: !!int \"42\"
float: !!float 1
custom: !Ref thing
customseq: !Seq [1, 2]
binary: !!binary aGVsbG8=
octal: 0o17
hex: 0x1f
inf: .inf
nan: .nan
date: 2001-12-14
quoted: \"a\\tb\"
folded: >
  one
  two
literal: |
  x
   y
";

const KEYS: &str = "\
1: integer key
true: bool key
null: null key
1.5: float key
~: tilde key
\"2\": quoted key
0x10: hex key
";

const MULTI: &str =
    "--- # doc 1\na: &x 1\nb: *x\n--- !!map\n2: two\n...\n---\n- 3\n- [4, {5: five}]\n";

/// Every fixture, by the name the rows `load`.
const FILES: &[(&str, &[u8])] = &[
    ("anchors.yaml", ANCHORS.as_bytes()),
    ("tags.yaml", TAGS.as_bytes()),
    ("keys.yaml", KEYS.as_bytes()),
    ("multi.yaml", MULTI.as_bytes()),
    ("seqkey.yaml", b"[1, 2]: seq key\n"),
    ("mapkey.yaml", b"{k: v}: map key\n"),
    ("blockkey.yaml", b"? |\n  block key\n: complex\n"),
    ("collide.yaml", b"[1, 2]: seq key\n{k: v}: map key\n"),
    ("dup.yaml", b"first: 1\nfirst: 2\n"),
    ("comment.yaml", b"# only a comment\n"),
    ("scalar.yaml", b"scalar\n"),
    ("bom.yaml", b"\xef\xbb\xbfbom: 1\n"),
    ("empty.yaml", b""),
    ("bad.yaml", b"a: [1,\n"),
    ("surrogate.yaml", b"a: \"\\ud800\"\n"),
];

/// `program` with every `@name` replaced by the fixture's path in `dir`, run as `jq -nc`; the
/// directory is written back as `<dir>` in standard error.
fn run(dir: &Path, program: &str) -> Result<(String, String, i32)> {
    let mut program = program.to_string();
    for (name, _) in FILES {
        let path = dir.join(name);
        program = program.replace(&format!("@{name}"), path.to_str().unwrap());
    }
    let (out, err, code) = run_jq_full(&["-nc", &program], None)?;
    let err = err.replace(dir.to_str().unwrap(), "<dir>");
    Ok((out, err, code))
}

#[test]
fn test_8072_jq_load_of_yaml_answers_as_before() -> Result<()> {
    let dir = tempfile::tempdir()?;
    for (name, bytes) in FILES {
        std::fs::write(dir.path().join(name), bytes)?;
    }
    // (program, standard output)
    let rows: &[(&str, &str)] = &[
        (
            r#"load("@anchors.yaml")"#,
            r#"{"base":{"x":1,"y":["a","b"]},"copy":{"x":1,"y":["a","b"]},"merged":{"x":1,"y":2},"list":[{"x":1,"y":["a","b"]},"scalar","scalar"]}"#,
        ),
        (
            r#"load("@anchors.yaml") | .copy.y[1], (.merged | keys), (.list | map(type))"#,
            "\"b\"\n[\"x\",\"y\"]\n[\"object\",\"string\",\"string\"]",
        ),
        (
            r#"load("@tags.yaml")"#,
            r#"{"tagged":"123","int":42,"float":1,"custom":"thing","customseq":[1,2],"binary":"aGVsbG8=","octal":15,"hex":31,"inf":1.7976931348623157e+308,"nan":null,"date":"2001-12-14","quoted":"a\tb","folded":"one two\n","literal":"x\n y\n"}"#,
        ),
        (
            r#"load("@tags.yaml") | .inf == infinite, (.nan | isnan), (map_values(type) | [.[]] | unique)"#,
            "true\ntrue\n[\"array\",\"number\",\"string\"]",
        ),
        (
            r#"load("@keys.yaml")"#,
            r#"{"1":"integer key","true":"bool key","null":"null key","1.5":"float key","~":"tilde key","2":"quoted key","0x10":"hex key"}"#,
        ),
        (
            r#"load("@keys.yaml") | with_entries(.value |= length)"#,
            r#"{"1":11,"true":8,"null":8,"1.5":9,"~":9,"2":10,"0x10":7}"#,
        ),
        (
            r#"load("@multi.yaml")"#,
            r#"[{"a":1,"b":1},{"2":"two"},[3,[4,{"5":"five"}]]]"#,
        ),
        (
            r#"load("@multi.yaml") | .[0].b, (.[2][1][1] | to_entries)"#,
            "1\n[{\"key\":\"5\",\"value\":\"five\"}]",
        ),
        (
            r#"[limit(2; load("@multi.yaml")[])]"#,
            r#"[{"a":1,"b":1},{"2":"two"}]"#,
        ),
        (r#"load("@seqkey.yaml")"#, r#"{"":"seq key"}"#),
        (r#"load("@mapkey.yaml")"#, r#"{"":"map key"}"#),
        (r#"load("@blockkey.yaml")"#, r#"{"block key\n":"complex"}"#),
        (r#"load("@dup.yaml")"#, r#"{"first":2}"#),
        (r#"load("@comment.yaml")"#, "null"),
        (r#"load("@scalar.yaml")"#, r#""scalar""#),
        (r#"load("@bom.yaml")"#, r#"{"bom":1}"#),
        (r#"[load("@keys.yaml", "@multi.yaml") | length]"#, "[7,3]"),
        (r#"load("@bad.yaml")?"#, ""),
    ];
    for (program, want) in rows {
        let (out, err, code) = run(dir.path(), program)?;
        assert_eq!((out.trim_end(), code), (*want, 0), "{program}: {err}");
    }
    // (program, standard error); each exits 5 with nothing on standard output.
    let errors: &[(&str, &str)] = &[
        (
            r#"load("@collide.yaml")"#,
            "jq: error (at <unknown>): object key \"\" is ambiguous: a complex or undecodable key's display form collides with another key of the same name and cannot be represented",
        ),
        (
            r#"load("@empty.yaml")"#,
            "jq: error (at <unknown>): load: failed to parse YAML file '<dir>/empty.yaml': empty input",
        ),
        (
            r#"load("@bad.yaml")"#,
            "jq: error (at <unknown>): load: failed to parse YAML file '<dir>/bad.yaml': unexpected end of input: flow sequence",
        ),
        (
            r#"load("@surrogate.yaml")"#,
            "jq: error (at <unknown>): invalid escape sequence",
        ),
        // A decode failure is not suppressed (#1620).
        (
            r#"load("@surrogate.yaml")?"#,
            "jq: error (at <unknown>): invalid escape sequence",
        ),
    ];
    for (program, want) in errors {
        let (out, err, code) = run(dir.path(), program)?;
        assert_eq!(
            (out.as_str(), err.trim_end(), code),
            ("", *want, 5),
            "{program}"
        );
    }
    Ok(())
}
