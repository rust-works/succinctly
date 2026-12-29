//! #9455: writes of a `with_entries` body that read their entry (`.value.e.p = .key`) and go through an
//! alias. Each entry writes to the anchor's node in turn, from the first to the last.
//!
//! Every row is yq v4.53.3's answer, except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str =
    "x: &x {p: 1}\ns:\n  web: {i: w, e: *x}\n  api: {i: a, e: *x}\n  db: {i: d, e: {p: 2}}\n";

fn json(filter: &str, doc: &str) -> Result<(String, i32)> {
    let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
    Ok((stdout.trim_end().to_string(), code))
}

/// Every row whose answer is not the expected one, so that one run names them all.
#[derive(Default)]
struct Wrong(Vec<String>);

impl Wrong {
    fn check(&mut self, row: &str, (stdout, code): (String, i32), out: &str) {
        if (stdout.as_str(), code) != (out, 0) {
            self.0
                .push(format!("{row}\n   got {code} {stdout:?}\n  want 0 {out:?}"));
        }
    }

    fn report(self) -> Result<()> {
        assert!(self.0.is_empty(), "{}", self.0.join("\n"));
        Ok(())
    }
}

#[test]
fn a_write_that_reads_its_entry_reaches_the_shared_node_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".s |= with_entries(.value.e.N = .key)", r#"{"x":{"p":1,"N":"api"},"s":{"web":{"i":"w","e":{"p":1,"N":"api"}},"api":{"i":"a","e":{"p":1,"N":"api"}},"db":{"i":"d","e":{"p":2,"N":"db"}}}}"#),
        (r#".s |= with_entries(.value.e.N = "a-" + .key)"#, r#"{"x":{"p":1,"N":"a-api"},"s":{"web":{"i":"w","e":{"p":1,"N":"a-api"}},"api":{"i":"a","e":{"p":1,"N":"a-api"}},"db":{"i":"d","e":{"p":2,"N":"a-db"}}}}"#),
        (".s |= with_entries(.value.e.N = (.key | upcase))", r#"{"x":{"p":1,"N":"API"},"s":{"web":{"i":"w","e":{"p":1,"N":"API"}},"api":{"i":"a","e":{"p":1,"N":"API"}},"db":{"i":"d","e":{"p":2,"N":"DB"}}}}"#),
        (r#".s |= with_entries(.value.e.N = "\(.key)-x")"#, r#"{"x":{"p":1,"N":"api-x"},"s":{"web":{"i":"w","e":{"p":1,"N":"api-x"}},"api":{"i":"a","e":{"p":1,"N":"api-x"}},"db":{"i":"d","e":{"p":2,"N":"db-x"}}}}"#),
        (r#".s |= with_entries(.value.e.N = "\(.value.i):\(.key)")"#, r#"{"x":{"p":1,"N":"a:api"},"s":{"web":{"i":"w","e":{"p":1,"N":"a:api"}},"api":{"i":"a","e":{"p":1,"N":"a:api"}},"db":{"i":"d","e":{"p":2,"N":"d:db"}}}}"#),
        (r#".s |= with_entries(.value.e.N = "\(.key | upcase)-x")"#, r#"{"x":{"p":1,"N":"API-x"},"s":{"web":{"i":"w","e":{"p":1,"N":"API-x"}},"api":{"i":"a","e":{"p":1,"N":"API-x"}},"db":{"i":"d","e":{"p":2,"N":"DB-x"}}}}"#),
        (r#".s |= with_entries(.value.e.N += .key + ",")"#, r#"{"x":{"p":1,"N":"web,api,"},"s":{"web":{"i":"w","e":{"p":1,"N":"web,api,"}},"api":{"i":"a","e":{"p":1,"N":"web,api,"}},"db":{"i":"d","e":{"p":2,"N":"db,"}}}}"#),
        (".s |= with_entries(.value.e.N = .value.i)", r#"{"x":{"p":1,"N":"a"},"s":{"web":{"i":"w","e":{"p":1,"N":"a"}},"api":{"i":"a","e":{"p":1,"N":"a"}},"db":{"i":"d","e":{"p":2,"N":"d"}}}}"#),
        (".s |= with_entries(.value.e.N = .key | .value.e.p += 1)", r#"{"x":{"p":3,"N":"api"},"s":{"web":{"i":"w","e":{"p":3,"N":"api"}},"api":{"i":"a","e":{"p":3,"N":"api"}},"db":{"i":"d","e":{"p":3,"N":"db"}}}}"#),
        (r#".s |= with_entries(.value.e.N = (.key | sub("a"; "o") | split("p") | .[0]))"#, r#"{"x":{"p":1,"N":"o"},"s":{"web":{"i":"w","e":{"p":1,"N":"o"}},"api":{"i":"a","e":{"p":1,"N":"o"}},"db":{"i":"d","e":{"p":2,"N":"db"}}}}"#),
        (r#".s |= with_entries(.value.e.N = {"n": .key, "l": [.value.i]})"#, r#"{"x":{"p":1,"N":{"n":"api","l":["a"]}},"s":{"web":{"i":"w","e":{"p":1,"N":{"n":"api","l":["a"]}}},"api":{"i":"a","e":{"p":1,"N":{"n":"api","l":["a"]}}},"db":{"i":"d","e":{"p":2,"N":{"n":"db","l":["d"]}}}}}"#),
        (".s |= with_entries(del(.value.e.p) | .value.N = .key)", r#"{"x":{},"s":{"web":{"i":"w","e":{},"N":"web"},"api":{"i":"a","e":{},"N":"api"},"db":{"i":"d","e":{},"N":"db"}}}"#),
        (".s |= with_entries(.value.e = .key)", r#"{"x":{"p":1},"s":{"web":{"i":"w","e":"web"},"api":{"i":"a","e":"api"},"db":{"i":"d","e":"db"}}}"#),
        (".s[] |= with_entries(.value.N = .key)", r#"{"x":{"p":1,"N":"e"},"s":{"web":{"i":"w","e":{"p":1,"N":"e"}},"api":{"i":"a","e":{"p":1,"N":"e"}},"db":{"i":"d","e":{"p":2,"N":"e"}}}}"#),
        (".s |= map_values(with_entries(.value.N = .key))", r#"{"x":{"p":1,"N":"e"},"s":{"web":{"i":"w","e":{"p":1,"N":"e"}},"api":{"i":"a","e":{"p":1,"N":"e"}},"db":{"i":"d","e":{"p":2,"N":"e"}}}}"#),
        (r#".s |= with_entries(select(.key != "api") | .value.e.N = .key)"#, r#"{"x":{"p":1,"N":"web"},"s":{"web":{"i":"w","e":{"p":1,"N":"web"}},"db":{"i":"d","e":{"p":2,"N":"db"}}}}"#),
    ];
    let mut wrong = Wrong::default();
    for (filter, out) in rows {
        wrong.check(filter, json(filter, DOC)?, out);
    }
    wrong.report()
}

#[test]
fn the_aliases_stay_aliases_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (".s |= with_entries(.value.e.N = .key)", "x: &x {p: 1, N: api}\ns:\n  web: {i: w, e: *x}\n  api: {i: a, e: *x}\n  db: {i: d, e: {p: 2, N: db}}\n"),
        (r#".s |= with_entries(select(.key != "api") | .value.e.N = .key)"#, "x: &x {p: 1, N: web}\ns:\n  web: {i: w, e: *x}\n  db: {i: d, e: {p: 2, N: db}}\n"),
    ];
    let mut wrong = Wrong::default();
    for (filter, out) in rows {
        wrong.check(filter, run_yq_stdin(filter, DOC, &[])?, out);
    }
    wrong.report()
}

/// An anchor inside the mapping is copied with it, so its aliases no longer follow it, also where the
/// mapping is reached through an alias. A write beside the aliases reaches no shared node.
#[test]
fn a_body_that_reaches_no_shared_node_keeps_its_answer_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("s:\n  web: {e: &x {p: 1}}\n  api: {e: *x}\n", ".s |= with_entries(.value.e.N = .key)", r#"{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}}"#),
        ("x: &x {p: 1}\ns:\n  web: {i: w, e: *x}\n  api: {e: *x}\n", ".s |= with_entries(.value.N = .key)", r#"{"x":{"p":1},"s":{"web":{"i":"w","e":{"p":1},"N":"web"},"api":{"e":{"p":1},"N":"api"}}}"#),
        ("x: &x\n  s:\n    web: {e: &e {p: 1}}\n    api: {e: *e}\ny: *x\n", ".y.s |= with_entries(.value.e.N = .key)", r#"{"x":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}},"y":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}}}"#),
        ("x: &x\n  s:\n    web: {e: &e {p: 1}}\n    api: {e: *e}\ny: *x\n", ".y?.s |= with_entries(.value.e.N = .key)", r#"{"x":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}},"y":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}}}"#),
        ("x: &x\n  s:\n    web: {e: &e {p: 1}}\n    api: {e: *e}\ny: *x\n", ".x.s |= with_entries(.value.e.N = .key)", r#"{"x":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}},"y":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}}}"#),
        ("x: &x\n  s:\n    web: {e: &e {p: 1}}\n    api: {e: *e}\ny: *x\n", r#".y.s |= with_entries(select(.key != "zz") | .value.e.N = .key)"#, r#"{"x":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}},"y":{"s":{"web":{"e":{"p":1,"N":"web"}},"api":{"e":{"p":1,"N":"api"}}}}}"#),
        ("k: &k foo\nx: &x {p: 1}\ns: {*k : {e: *x}, b: {}}\n", ".s |= with_entries(.value.N = .key)", r#"{"k":"foo","x":{"p":1},"s":{"foo":{"e":{"p":1},"N":"foo"},"b":{"N":"b"}}}"#),
    ];
    let mut wrong = Wrong::default();
    for (doc, filter, out) in rows {
        wrong.check(&format!("{filter} over {doc:?}"), json(filter, doc)?, out);
    }
    wrong.report()
}

/// Left as they were before #9455, where yq writes to the anchor: a key that is not a string, a
/// document that merges mappings, more than 16 entries, each of which may copy the document, and a
/// list written into a string.
#[test]
fn a_body_that_cannot_be_split_does_not_reach_the_anchor_9455() -> Result<()> {
    let key = ".s |= with_entries(.value.e.N = .key) | .x";
    let list = r#".s |= with_entries(.value.e.N = "\([.key])") | .x"#;
    let many = |n: usize| {
        let entries: Vec<String> = (0..n).map(|i| format!("k{i}: {{e: *x}}")).collect();
        format!("x: &x {{p: 1}}\ns: {{{}}}\n", entries.join(", "))
    };
    let kept = r#"{"p":1}"#;
    let mut wrong = Wrong::default();
    for (filter, doc, out) in [
        (
            key,
            "x: &x {p: 1}\ns: {1: {e: *x}, a: {e: *x}}\n".to_string(),
            kept,
        ),
        (
            key,
            "x: &x {p: 1}\ns: {a: {<<: *x, e: *x}}\n".to_string(),
            kept,
        ),
        (key, many(16), r#"{"p":1,"N":"k15"}"#),
        (key, many(17), kept),
        (list, DOC.to_string(), kept),
    ] {
        wrong.check(&format!("{filter} over {doc:?}"), json(filter, &doc)?, out);
    }
    wrong.report()
}
