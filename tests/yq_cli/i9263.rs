//! #9263: duplicate mapping key anchors stay on their own key across writes and stay sound
//! under redeclaration, `-S`, `explode`, `del`, merges, `to_entries`/`from_entries`, and `load`.

use std::process::{Command, Stdio};

use anyhow::Result;

use crate::run_yq_stdin;

/// Assert exact YAML output and verify it round-trips back to the same JSON as direct evaluation.
fn rt(flags: &[&str], filter: &str, input: &str, yaml: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(filter, input, flags)?;
    assert_eq!((out.as_str(), code), (yaml, 0), "{filter} {input:?}");
    let mut jf = flags.to_vec();
    jf.extend(["-o=json", "-I=0"]);
    let (want, jrc) = run_yq_stdin(filter, input, &jf)?;
    assert_eq!(jrc, 0, "json {filter} {input:?}");
    let (got, rc) = run_yq_stdin(".", &out, &["-o=json", "-I=0"])?;
    assert_eq!((got.as_str(), rc), (want.as_str(), 0), "rt {out:?}");
    Ok(())
}

const E: &[&str] = &[];
const S: &[&str] = &["-S"];
const W: &str = ".zz = 1";
const KB: &str = "&a k: 1\nk: 2\nb: *a\n";
const Q1: &str = "&q \"1\": a\n1: b\nc: *q\n";
const C2O: &str = "&q0 !t x: ~\n&q1 1: *q0\n&q0 \"x\": *q1\n";

#[test]
fn earlier_duplicate_key_anchor_stays_and_resolves_9263() -> Result<()> {
    for doc in [
        KB,
        "&a k: 1\nb: *a\nk: 2\n",
        "&a k: 1\nk: 2\nk: 3\nb: *a\n",
        Q1,
        "&a 1: x\n\"1\": y\nc: *a\n",
        "&q !!str 1: a\n1: b\nc: *q\n",
        "&q !!int 1: a\n\"1\": b\nc: *q\n",
        "&q 2020-01-01: a\n\"2020-01-01\": b\nc: *q\n",
        "m:\n  &a k: 1\n  k: 2\nn:\n  b: *a\n",
        "&a x: 1\nx: 2\nm:\n  *a : 3\n",
        "v: &k x\n&a p: 1\np: 2\n*k : 3\n",
        "&a k: 1\nb: *a\n&a k: 2\nc: *a\n",
        "&a \"1\": x\nb: *a\n&a 1: y\nc: *a\n",
        "&a k: 1\nb: *a\nm: &a 99\nc: *a\nk: 2\n",
    ] {
        rt(E, W, doc, &format!("{doc}zz: 1\n"))?;
    }
    let (flow, bang) = ("{&a k: 1, k: 2, b: *a}\n", "&q ! 1: a\n\"1\": b\nc: *q\n");
    for (doc, out) in [
        (flow, "{&a k: 1, k: 2, b: *a, zz: 1}\n"),
        (bang, "&q 1: a\n\"1\": b\nc: *q\nzz: 1\n"),
        ("a: &v x\n*v : 1\nx: 2\n", "a: &v x\nx: 1\nx: 2\nzz: 1\n"),
        ("k: &a 1\nk: 2\nb: *a\n", "k: &a 1\nk: 2\nb: *a\nzz: 1\n"),
    ] {
        rt(E, W, doc, out)?;
    }
    Ok(())
}

#[test]
fn soundness_sort_del_explode_merges_entries_and_load_9263() -> Result<()> {
    let (ex, tefe) = ("explode(.)", "to_entries | from_entries");
    let c2 = "&q0 !t x: ~\n&q1 1: *q0\n&q0 \"x\": *q1\nc: a\n";
    let (kz, sq) = ("&a k: 1\nk: 2\nz: *a\n", "&q \"1\": a\nz: *q\n&q 1: b\n");
    let sb = "&q \"1\": a\nz: *q\n&q ! 1: b\n";
    let si = "&q 1: a\nz: *q\n&q \"1\": b\n";
    let mn = "m:\n  &a k: 1\n  k: 2\nn:\n  b: *a\n";
    let m1 = "a_base: &m\n  x: 1\nuse:\n  <<: *m\n  y: 2\n&m m: 1\nm: 2\n";
    let m1o = "a_base: &m\n  x: 1\n&m m: 1\nm: 2\nuse:\n  x: 1\n  y: 2\nzz: 1\n";
    let m2 = "a_base: &m\n  x: 1\nuse:\n  <<: *m\n  1: a\n";
    let m2o = "a_base: &m\n  x: 1\nuse:\n  x: 1\n  1: a\n  \"1\": 9\n";
    let m3 = "a_base: &m\n  x: 1\nuse:\n  <<: *m\n  0:\n    &m k: 1\n    k: 2\n";
    let m3o = "a_base: &m\n  x: 1\nuse:\n  0:\n    &m k: 1\n    k: 2\n  x: 1\nzz: 1\n";
    let cp = "b:\n  &k x: 1\n  x: 2\n  c: *k\n";
    let cpo = "b:\n  &k x: 1\n  x: 2\n  c: *k\nx:\n  - x: 1\n    x: 2\n    c: *k\n";
    for (fl, f, doc, out) in [
        (E, "del(.c)", c2, C2O),
        (
            S,
            "del(.c)",
            c2,
            "&q1 1: !t x\n&q0 !t x: ~\n&q0 \"x\": *q1\n",
        ),
        (S, W, KB, "b: k\n&a k: 1\nk: 2\nzz: 1\n"),
        (S, W, kz, "&a k: 1\nk: 2\nz: *a\nzz: 1\n"),
        (S, W, sq, "&q \"1\": a\n&q 1: b\nz: \"1\"\nzz: 1\n"),
        (S, W, sb, "&q \"1\": a\n&q 1: b\nz: \"1\"\nzz: 1\n"),
        (S, W, si, "&q 1: a\n&q \"1\": b\nz: 1\nzz: 1\n"),
        (E, "del(.k)", KB, "b: k\n"),
        (E, ex, KB, "k: 1\nk: 2\nb: k\n"),
        (E, ex, Q1, "\"1\": a\n1: b\nc: \"1\"\n"),
        (E, ex, "v: &a k\n*a : 1\n", "v: k\nk: 1\n"),
        (E, "explode(.m)", mn, "m:\n  k: 1\n  k: 2\nn:\n  b: k\n"),
        (E, "explode(.n)", mn, "m:\n  &a k: 1\n  k: 2\nn:\n  b: k\n"),
        (S, W, m1, m1o),
        (E, ".use += {\"1\": 9}", m2, m2o),
        (S, W, m3, m3o),
        (E, "keys", "&a 1: x\n\"1\": y\n", "- &a 1\n- \"1\"\n"),
        (E, "to_entries | .[1]", KB, "key: k\nvalue: 2\n"),
        (E, tefe, KB, KB),
        (E, tefe, Q1, Q1),
        (E, ".x = [.b]", cp, cpo),
    ] {
        rt(fl, f, doc, out)?;
    }
    let dir = tempfile::tempdir()?;
    for doc in [KB, C2O] {
        std::fs::write(dir.path().join("f0"), doc)?;
        let out = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-n", "load(\"f0\") | .zz = 1"])
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()?;
        assert!(out.status.success());
        assert_eq!(String::from_utf8(out.stdout)?, format!("{doc}zz: 1\n"));
    }
    Ok(())
}
