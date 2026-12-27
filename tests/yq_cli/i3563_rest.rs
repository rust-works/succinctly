//! #3563 remaining write cases: every non-root `!!null` container drops its content on any write.
//! Expected outputs are captured from yq v4.53.3 except the outer-alias safety row noted inline.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    ("a: !!null {b: 1}\nc: !!null [2, 3]\nd: 0\n", ".d = 1", &[], "a: !!null\nc: !!null\nd: 1\n"),
    ("a: !!null {b: 1}\nc: !!null [2, 3]\nd: 0\n", ".d = 1", &["-o=json", "-I=0"], "{\"a\":null,\"c\":null,\"d\":1}\n"),
    ("a: !!null {b: 1}\nc: !!null [2, 3]\nd: 0\n", ".a.x = 2", &[], "a:\n  x: 2\nc: !!null\nd: 0\n"),
    ("a: {b: !!null {c: 1}}\nz: 0\n", ".z = 1", &[], "a: {b: !!null ''}\nz: 1\n"),
    ("a: !!null {b: 1}\n", ".c = (.a | length)", &[], "a: !!null\nc: 0\n"),
    ("a: !!null {b: 1}\nc: 1\n", "(.a | select(.b)).c = 2", &[], "a: !!null\nc: 1\n"),
    ("a: !!null {b: 1}\nc: 1\n", "(.a | select(true)).c = 2", &[], "a:\n  c: 2\nc: 1\n"),
    ("a: !!null {b: 1}\nc: 1\n", "(.. | select(. == 1)) = 9", &[], "a: !!null\nc: 9\n"),
    ("a: !!null {b: 1}\nc: 1\n", r#"setpath(["a", "c"]; 2)"#, &[], "a:\n  c: 2\nc: 1\n"),
    ("l: [1, !!null {b: 2}]\n", "del(.l[0]) | .l[0].c = 2", &[], "l: [{c: 2}]\n"),
    ("a: !!null {b: 1}\nc: 1\n", r#""a" as $k | .[$k].c = 2"#, &[], "a:\n  c: 2\nc: 1\n"),
    ("a: !<tag:yaml.org,2002:null> {b: 1}\nz: 0\n", ".z = 1", &[], "a: !!null\nz: 1\n"),
    ("a: !<tag:yaml.org,2002:null> {b: 1}\nz: 0\n", ".a.c = 2", &[], "a:\n  c: 2\nz: 0\n"),
    ("%TAG !t! tag:yaml.org,2002:\n---\na: !t!null {b: 1}\nz: 0\n", ".z = 1", &[], "a: !!null\nz: 1\n"),
    ("%TAG !t! tag:yaml.org,2002:\n---\na: !t!null {b: 1}\nz: 0\n", ".a.c = 2", &[], "a:\n  c: 2\nz: 0\n"),
    ("a: !!null # t\n  &x {b: 1}\n", ".a.c = 2", &[], "a: &x\n  c: 2\n"),
    ("a: !!null # t\n  &x {b: 1}\n", "del(.a.b)", &[], "a: &x !!null\n"),
    ("a: &x # t\n  !!null {b: 1}\n", ".a.c = 2", &[], "a: &x\n  c: 2\n"),
    ("a: !!null # t\n  &x {b: 1}\nz: 9\n", ".a.c = (.z | line)", &[], "a: &x\n  c: 3\nz: 9\n"),
    ("a: !!null\n  b: 1\n  d: 2\nz: 9\n", ".a.c = (.z | line)", &[], "a:\n  c: 4\nz: 9\n"),
    ("a: !!null {\n  b: 1,\n  d: 2\n}\nz: 9\n", ".a.c = (.z | line)", &[], "a:\n  c: 5\nz: 9\n"),
    ("l: [!!null {b: 1}, 9]\n", ".l[0].c = (.l[1] | column)", &[], "l: [{c: 20}, 9]\n"),
    ("# top\na: !!null {b: 1}\n# hz\nz: 9\n", ".a.c = (.z | line)", &[], "# top\na:\n  c: 3\n# hz\nz: 9\n"),
    ("# top\na: !!null\n  b: 1\n# hz\nz: 9\n", ".a.c = (.z | line)", &[], "# top\na:\n  c: 4\n# hz\nz: 9\n"),
    ("# top\na: !!null {}\n# hz\nz: 9\n", ".a.c = (.z | line)", &[], "# top\na:\n  c: 3\n# hz\nz: 9\n"),
    ("l: [!!null {}, 9] # c\n", ".l[0].c = (.l[1] | column)", &[], "l: [{c: 16}, 9] # c\n"),
    ("a: &x !!null {b: 1}\ny: *x\n", ".a.c = 2", &[], "a: &x\n  c: 2\ny: *x\n"),
    ("a: &x !!null {b: 1}\ny: *x\n", ".y.c = 2", &[], "a: &x\n  c: 2\ny: *x\n"),
    ("a: &x !!null {b: 1}\ny: *x\n", ".z = 1", &[], "a: &x !!null\ny: *x\nz: 1\n"),
    ("a: &x\n  inner: !!null {b: 1}\ny: *x\n", ".a.inner.c = 2", &[], "a: &x\n  inner:\n    c: 2\ny: *x\n"),
    ("z: 0\n---\na: !!null {b: 1}\n", ".a.c = 2", &[], "z: 0\na:\n  c: 2\n---\na:\n  c: 2\n"),
    // Permitted divergence: inner `&x` aliased outside keeps `a` intact while cutting `c`.
    ("a: !!null {b: &x 1}\ny: *x\nc: !!null {d: 2}\n", ".z = 1", &[], "a: !!null {b: &x 1}\ny: *x\nc: !!null\nz: 1\n"),
    ("a: !!null {b: 1}\n", ".a.c = 2", &["--eval-all"], "a:\n  c: 2\n"),
    ("a: !!null {b: 1}\n---\na: !!null {d: 2}\n", "select(di == 0).a.c = 2", &["--eval-all", "-o=json", "-I=0"], "{\"a\":{\"c\":2}}\n{\"a\":null}\n"),
    ("a: !!null\n  b: 1\nz: 9\n---\na: !!null\n  d: 2\nz: 8\n", ".a.c = (.z | line)", &["--eval-all"], "a:\n  c: 7\nz: 9\n---\na:\n  c: 7\nz: 8\n"),
    ("a: &x !!null {b: 1}\ny: *x\n---\na: !!null {d: 2}\n", ".a.c = 2", &["--eval-all"], "a: &x\n  c: 2\ny: *x\n---\na:\n  c: 2\n"),
];

#[test]
fn test_3563_all_non_root_null_containers_cut_on_writes() -> Result<()> {
    for &(input, filter, args, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, input, args)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{args:?} {filter} on {input:?}"
        );
    }
    let dir = TempDir::new()?;
    let (f1, f2) = (dir.path().join("a.yaml"), dir.path().join("b.yaml"));
    std::fs::write(&f1, "a: !!null {b: 1}\n")?;
    std::fs::write(&f2, "z: 1\n")?;
    let (out, err, code) = run_yq_files("select(fi == 0).a.c = 2", &[&f1, &f2], &["ea", "-i"])?;
    assert_eq!((out.as_str(), err.as_str(), code), ("", "", 0));
    assert_eq!(std::fs::read_to_string(&f1)?, "a:\n  c: 2\n---\nz: 1\n");
    Ok(())
}
