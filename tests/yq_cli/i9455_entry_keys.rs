//! #9455: a `with_entries` body that writes its entry's key beside the value, and conditions that ask
//! `.value`, or whether a node has a key, ahead of a write through an alias. The write reaches the
//! anchor's node.
//!
//! Every row is yq v4.53.3's answer, except where a test says otherwise.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "x: &x {p: 1}\ns:\n  web: {i: w, e: *x}\n  api: {i: a, e: *x}\n  db: {i: d, e: {p: 2}}\n  job: {i: j}\nt: {k: {e: *x}}\n";

fn check(rows: &[(&str, &str)], args: &[&str]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, DOC, args)?;
        if (stdout.trim_end(), code) != (*out, 0) {
            wrong.push(format!(
                "{filter}\n   got {code} {stdout:?}\n  want 0 {out:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_body_that_writes_the_key_writes_to_the_shared_node_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".s |= with_entries(.key |= "x-" + . | .value.e.p = 9)"#, r#"{"x":{"p":9},"s":{"x-web":{"i":"w","e":{"p":9}},"x-api":{"i":"a","e":{"p":9}},"x-db":{"i":"d","e":{"p":9}},"x-job":{"i":"j","e":{"p":9}}},"t":{"k":{"e":{"p":9}}}}"#),
        (r#".s |= with_entries(.value.e.p += 1 | .key = "x-" + .key)"#, r#"{"x":{"p":3},"s":{"x-web":{"i":"w","e":{"p":3}},"x-api":{"i":"a","e":{"p":3}},"x-db":{"i":"d","e":{"p":3}},"x-job":{"i":"j","e":{"p":1}}},"t":{"k":{"e":{"p":3}}}}"#),
        (".s |= with_entries(.value.e.N = .key | .key |= upcase)", r#"{"x":{"p":1,"N":"api"},"s":{"WEB":{"i":"w","e":{"p":1,"N":"api"}},"API":{"i":"a","e":{"p":1,"N":"api"}},"DB":{"i":"d","e":{"p":2,"N":"db"}},"JOB":{"i":"j","e":{"N":"job"}}},"t":{"k":{"e":{"p":1,"N":"api"}}}}"#),
        (r#".s |= with_entries(select(.key == "web") | .key = "z" | .value.e.p = 9)"#, r#"{"x":{"p":9},"s":{"z":{"i":"w","e":{"p":9}}},"t":{"k":{"e":{"p":9}}}}"#),
        (r#".s |= with_entries(select(.key != "api") | .key |= sub("b"; "p") | del(.value.e.p))"#, r#"{"x":{},"s":{"wep":{"i":"w","e":{}},"dp":{"i":"d","e":{}},"jop":{"i":"j"}},"t":{"k":{"e":{}}}}"#),
        (r#".s |= with_entries(.key = "\(.key)-t" | .value |= (.e.p = 9))"#, r#"{"x":{"p":9},"s":{"web-t":{"i":"w","e":{"p":9}},"api-t":{"i":"a","e":{"p":9}},"db-t":{"i":"d","e":{"p":9}},"job-t":{"i":"j","e":{"p":9}}},"t":{"k":{"e":{"p":9}}}}"#),
        (r#".s |= with_entries(.key |= (split("e") | .[0]) | .value.e.p = 9)"#, r#"{"x":{"p":9},"s":{"w":{"i":"w","e":{"p":9}},"api":{"i":"a","e":{"p":9}},"db":{"i":"d","e":{"p":9}},"job":{"i":"j","e":{"p":9}}},"t":{"k":{"e":{"p":9}}}}"#),
        (r#"(.s, .t) |= with_entries(.key += "s" | .value.e.p += 1)"#, r#"{"x":{"p":4},"s":{"webs":{"i":"w","e":{"p":4}},"apis":{"i":"a","e":{"p":4}},"dbs":{"i":"d","e":{"p":3}},"jobs":{"i":"j","e":{"p":1}}},"t":{"ks":{"e":{"p":4}}}}"#),
        (r#".s |= with_entries(select((.value | has("e")) and .value.i == "a") | .key = "k" | .value.e.p = 9)"#, r#"{"x":{"p":9},"s":{"k":{"i":"a","e":{"p":9}}},"t":{"k":{"e":{"p":9}}}}"#),
        (r#".s |= with_entries(.key |= "x-" + . | .value.e = {"p": 3})"#, r#"{"x":{"p":1},"s":{"x-web":{"i":"w","e":{"p":3}},"x-api":{"i":"a","e":{"p":3}},"x-db":{"i":"d","e":{"p":3}},"x-job":{"i":"j","e":{"p":3}}},"t":{"k":{"e":{"p":1}}}}"#),
    ];
    check(rows, &["-o=json", "-I=0"])
}

#[test]
fn a_condition_on_the_value_or_a_key_writes_to_the_shared_node_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".s |= with_entries(select(.value.i == "w") | .value.e.p = 9)"#, r#"{"x":{"p":9},"s":{"web":{"i":"w","e":{"p":9}}},"t":{"k":{"e":{"p":9}}}}"#),
        (r#".s |= with_entries(select(.value.i | test("^[wa]")) | .value.e.p += 1)"#, r#"{"x":{"p":3},"s":{"web":{"i":"w","e":{"p":3}},"api":{"i":"a","e":{"p":3}}},"t":{"k":{"e":{"p":3}}}}"#),
        (r#".s |= with_entries(select(.value.i != "d") | .value.e.N = .key)"#, r#"{"x":{"p":1,"N":"api"},"s":{"web":{"i":"w","e":{"p":1,"N":"api"}},"api":{"i":"a","e":{"p":1,"N":"api"}},"job":{"i":"j","e":{"N":"job"}}},"t":{"k":{"e":{"p":1,"N":"api"}}}}"#),
        (r#".s |= with_entries(select(.value | has("e")) | .value.e.p += 1)"#, r#"{"x":{"p":3},"s":{"web":{"i":"w","e":{"p":3}},"api":{"i":"a","e":{"p":3}},"db":{"i":"d","e":{"p":3}}},"t":{"k":{"e":{"p":3}}}}"#),
        (r#".s |= with_entries(select(.value | has("e") | not) | .value.i = "n")"#, r#"{"x":{"p":1},"s":{"job":{"i":"n"}},"t":{"k":{"e":{"p":1}}}}"#),
        (r#".s |= map(select(has("e")) | .e.p += 1)"#, r#"{"x":{"p":3},"s":[{"i":"w","e":{"p":3}},{"i":"a","e":{"p":3}},{"i":"d","e":{"p":3}}],"t":{"k":{"e":{"p":3}}}}"#),
        (r#".s |= map_values(select(has("e")) | .e.p += 1)"#, r#"{"x":{"p":3},"s":{"web":{"i":"w","e":{"p":3}},"api":{"i":"a","e":{"p":3}},"db":{"i":"d","e":{"p":3}},"job":{"i":"j"}},"t":{"k":{"e":{"p":3}}}}"#),
        (r#".s |= map_values(select(has("zz") | not) | .e.p = 9)"#, r#"{"x":{"p":9},"s":{"web":{"i":"w","e":{"p":9}},"api":{"i":"a","e":{"p":9}},"db":{"i":"d","e":{"p":9}},"job":{"i":"j","e":{"p":9}}},"t":{"k":{"e":{"p":9}}}}"#),
    ];
    check(rows, &["-o=json", "-I=0"])
}

#[test]
fn the_aliases_stay_aliases_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".s |= with_entries(select(.value.i == "w") | .value.e.p = 9)"#, "x: &x {p: 9}\ns:\n  web: {i: w, e: *x}\nt: {k: {e: *x}}"),
        (r#".s |= map_values(select(has("e")) | .e.p += 1)"#, "x: &x {p: 3}\ns:\n  web: {i: w, e: *x}\n  api: {i: a, e: *x}\n  db: {i: d, e: {p: 3}}\n  job: {i: j}\nt: {k: {e: *x}}"),
        (r#".s |= with_entries(select(.value | has("e")) | .value.e.p += 1)"#, "x: &x {p: 3}\ns:\n  web: {i: w, e: *x}\n  api: {i: a, e: *x}\n  db: {i: d, e: {p: 3}}\nt: {k: {e: *x}}"),
    ];
    check(rows, &[])
}

/// Left as they were before #9455, where a write to the anchor could be one yq does not make: a
/// condition that reads a node behind an alias, a key made of the value, a value made of the new key,
/// and a document that merges mappings. yq leaves `x` alone in the first and third, writes `p: 2` in
/// the second, `p: 3` in the fourth, `N: x-b` in the fifth and `p: 9` in the last.
#[test]
fn a_body_that_cannot_be_split_does_not_reach_the_anchor_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("x: &x {p: 1}\ns: {a: *x, b: {p: 1}}\n", r#".s |= with_entries(select(.value | has("p")) | .value.p = 9) | .x"#, r#"{"p":1}"#),
        ("x: &x {p: 1}\ns: {a: {n: *x}, b: {n: *x}}\n", ".s |= with_entries(select(.value.n.p == 1) | .value.n.p += 1) | .x", r#"{"p":1}"#),
        ("x: &x {p: 1}\ns: {a: {n: *x}, b: {n: *x}}\n", r#".s |= with_entries(select(.value.n | has("p")) | .value.n.p += 1) | .x"#, r#"{"p":1}"#),
        ("x: &x {p: 1}\ns: {a: {n: *x}, b: {n: *x}}\n", ".s |= with_entries(.key = .value.n.p | .value.n.p += 1) | .x", r#"{"p":1}"#),
        ("x: &x {p: 1}\ns: {a: {n: *x}, b: {n: *x}}\n", r#".s |= with_entries(.key |= "x-" + . | .value.n.N = .key) | .x"#, r#"{"p":1}"#),
        ("x: &x {p: 1}\nd: &d {q: 1}\ns: {a: {n: *x}, b: {<<: *d, n: *x}}\n", r#".s |= with_entries(.key |= "x-" + . | .value.n.p = 9) | .x"#, r#"{"p":1}"#),
    ];
    for (doc, filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

/// yq copies an anchor inside the mapping away from its aliases, so each entry keeps its own value.
#[test]
fn an_anchor_inside_the_mapping_is_not_shared_9455() -> Result<()> {
    let doc = "s: {a: {n: &x {p: 1}}, b: {n: *x}}\n";
    let filter = r#".s |= with_entries(.key |= "x-" + . | .value.n.p += 1)"#;
    let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
    let out = r#"{"s":{"x-a":{"n":{"p":2}},"x-b":{"n":{"p":2}}}}"#;
    assert_eq!((stdout.trim_end(), code), (out, 0));
    Ok(())
}

/// A constant is written in one pass, however many entries there are.
#[test]
fn many_entries_are_renamed_and_written_9455() -> Result<()> {
    let entries: Vec<String> = (0..3000).map(|i| format!("k{i}: {{e: *x}}")).collect();
    let doc = format!("x: &x {{p: 1}}\ns: {{{}}}\n", entries.join(", "));
    let filter = r#".s |= with_entries(.key |= "x-" + . | .value.e.p = 9) | [.x.p, .s["x-k2999"].e.p, (.s | length)]"#;
    let (stdout, code) = run_yq_stdin(filter, &doc, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.trim_end(), code), ("[9,9,3000]", 0));
    Ok(())
}

/// An entry that takes a key another entry had would be written through that entry's alias later, so
/// such a body still changes only the copies: the last row is `{"p":9}` in yq. A key that stays with
/// its own entry is no such key.
#[test]
fn an_entry_that_takes_the_key_of_another_keeps_its_own_node_9455() -> Result<()> {
    let doc = "x: &x {p: 1}\ns: {a: {e: *x}, b: {e: {p: 1}}, d: {e: *x}}\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str)] = &[
        (r#".s |= with_entries(.key |= sub("a"; "c") | .key |= sub("b"; "a") | .value.e.p = 9) | .s.a.e.p = 5 | .s"#, r#"{"c":{"e":{"p":9}},"a":{"e":{"p":5}},"d":{"e":{"p":9}}}"#),
        (r#".s |= with_entries(select(.key != "a") | .key |= sub("b"; "a") | .value.e.p = 9) | .s.a.e.p = 5 | .s"#, r#"{"a":{"e":{"p":5}},"d":{"e":{"p":9}}}"#),
        (r#".s |= with_entries(.key |= sub("d"; "z") | .value.e.p = 9) | [.x, .s]"#, r#"[{"p":9},{"a":{"e":{"p":9}},"b":{"e":{"p":9}},"z":{"e":{"p":9}}}]"#),
        (r#".s |= with_entries(.key |= sub("d"; "z") | .value.e.p = 9) | .s.a.e.p = 5 | .x"#, r#"{"p":5}"#),
        (r#".s |= with_entries(.key |= sub("a"; "b") | .value.e.p = 9) | .x"#, r#"{"p":1}"#),
    ];
    for (filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (*out, 0), "{filter}");
    }
    Ok(())
}

/// Several targets: the values are written at all of them before a key is, as a renamed entry would no
/// longer follow the anchor. The last two rows are as before #9455 (yq: `{"p":9}`, and `"x-q":9` in
/// `.s`): an entry takes the key of another, and a target has a second position.
#[test]
fn several_targets_are_renamed_after_their_writes_9455() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("x: &x {p: 1}\nw: {s: {a: {e: *x}, b: {e: *x}}, t: {k: {e: *x}}, u: {k: {e: {p: 5}}}}\n", r#".w[] |= with_entries(.key |= "x-" + . | .value.e.p += 1)"#, r#"{"x":{"p":4},"w":{"s":{"x-a":{"e":{"p":4}},"x-b":{"e":{"p":4}}},"t":{"x-k":{"e":{"p":4}}},"u":{"x-k":{"e":{"p":6}}}}}"#),
        ("x: &x {p: 1}\nw: {s: {a: {e: *x}, b: {e: *x}}, t: {k: {e: *x}}, u: {k: {e: {p: 5}}}}\n", "(.w.t, .w.s) |= with_entries(.value.e.N = .key | .key |= upcase)", r#"{"x":{"p":1,"N":"k"},"w":{"s":{"A":{"e":{"p":1,"N":"k"}},"B":{"e":{"p":1,"N":"k"}}},"t":{"K":{"e":{"p":1,"N":"k"}}},"u":{"k":{"e":{"p":5}}}}}"#),
        ("x: &x {p: 1}\nw: {s: {a: {e: *x}, b: {e: *x}}, t: {k: {e: *x}}, u: {k: {e: {p: 5}}}}\n", r#"(.w.s, .w.u) |= with_entries(select(.key != "b") | .key += "s" | .value.e.p = 9)"#, r#"{"x":{"p":9},"w":{"s":{"as":{"e":{"p":9}}},"t":{"k":{"e":{"p":9}}},"u":{"ks":{"e":{"p":9}}}}}"#),
        ("x: &x {p: 1}\nw: {s: {a: {e: *x}, b: {e: *x}}, t: {k: {e: *x}}, u: {k: {e: {p: 5}}}}\n", r#".w |= map_values(with_entries(.key |= "x-" + . | .value.e.p += 1))"#, r#"{"x":{"p":4},"w":{"s":{"x-a":{"e":{"p":4}},"x-b":{"e":{"p":4}}},"t":{"x-k":{"e":{"p":4}}},"u":{"x-k":{"e":{"p":6}}}}}"#),
        ("x: &x {p: 1}\nw: {s: {a: {e: *x}, b: {e: *x}}, t: {k: {e: *x}}, u: {k: {e: {p: 5}}}}\n", r#".w[] |= with_entries(.key |= sub("a"; "b") | .value.e.p = 9) | .x"#, r#"{"p":1}"#),
        ("x: &x {p: 1}\ns: &s {a: {e: *x}}\nt: {k: *s, l: {e: *x}}\n", r#"(.s, .t) |= with_entries(.key |= "x-" + . | .value.q = 9) | .s"#, r#"{"x-a":{"e":{"p":1},"q":9}}"#),
    ];
    let mut wrong = Vec::new();
    for (doc, filter, out) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.trim_end(), code) != (*out, 0) {
            wrong.push(format!(
                "{filter}\n   got {code} {stdout:?}\n  want 0 {out:?}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
