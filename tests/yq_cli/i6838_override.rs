//! #6838: an update body that deletes after a write, or that reads the mapping, changed only the
//! mapping's copy as soon as any mapping of the document overrode a merged key. It runs on the
//! source's node, as in yq, unless it reads or deletes that key. Every expected output was captured
//! from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const JSON: &[&str] = &["-o=json", "-I=0"];

/// `web` overrides the merged `image`.
const WEB: &str = "base: &base {image: a, ports: 80, env: {p: 1}, t: [5, 6]}\nweb: {<<: *base, image: b, n: 0}\napi: {<<: *base, n: 1}\n";
/// The override stands before the `<<`.
const BEFORE: &str = "base: &base {image: a, ports: 80, r: 1}\nweb: {image: b, <<: *base}\n";
/// The override is in a merged member.
const INNER: &str =
    "x: &x {p: 1, q: 2}\nbase: &base {n: {<<: *x, p: 5}, r: 1}\nweb: {<<: *base, i: 0}\n";
/// The two sources of a merged member both hold `z`.
const NESTED: &str = "a: &a {z: 1, x: 0}\nb: &b {z: 2, w: 3}\nbase: &base {n: {<<: [*a, *b], y: 0}, r: 1}\nm: {<<: *base, k: 1}\n";

/// (document, filter, stdout without its newline).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    (WEB, ".web |= (.ports = 1 | del(.env))", r#"{"base":{"image":"a","ports":1,"t":[5,6]},"web":{"ports":1,"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":1,"t":[5,6],"n":1}}"#),
    (WEB, "with(.web; .ports = 1 | del(.env))", r#"{"base":{"image":"a","ports":1,"t":[5,6]},"web":{"ports":1,"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":1,"t":[5,6],"n":1}}"#),
    (WEB, r#".web |= (.image = "z" | del(.ports))"#, r#"{"base":{"image":"a","env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"z","n":0},"api":{"image":"a","env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (.n = .ports + 1 | del(.ports))", r#"{"base":{"image":"a","env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"b","n":81},"api":{"image":"a","env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (.ports = .n | del(.env.p))", r#"{"base":{"image":"a","ports":0,"env":{},"t":[5,6]},"web":{"ports":0,"env":{},"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":0,"env":{},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (select(.n == 0) | .ports = 9)", r#"{"base":{"image":"a","ports":9,"env":{"p":1},"t":[5,6]},"web":{"ports":9,"env":{"p":1},"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":9,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".[] |= (select(.n == 1) | .ports = 7)", r#"{"base":{"image":"a","ports":7,"env":{"p":1},"t":[5,6]},"web":{"ports":7,"env":{"p":1},"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":7,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, "(.web, .api) |= (del(.env) | .ports = 1)", r#"{"base":{"image":"a","ports":1,"t":[5,6]},"web":{"ports":1,"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":1,"t":[5,6],"n":1}}"#),
    (WEB, r#"(.web, .api) |= (.n = .ports | .image += "x" | del(.ports))"#, r#"{"base":{"image":"ax","env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"bx","n":0},"api":{"image":"ax","env":{"p":1},"t":[5,6],"n":80}}"#),
    (WEB, ".web |= (.t[] = 3 | del(.ports))", r#"{"base":{"image":"a","env":{"p":1},"t":[3,3]},"web":{"env":{"p":1},"t":[3,3],"image":"b","n":0},"api":{"image":"a","env":{"p":1},"t":[3,3],"n":1}}"#),
    (WEB, ".web |= (.y = .env | del(.t))", r#"{"base":{"image":"a","ports":80,"env":{"p":1}},"web":{"ports":80,"env":{"p":1},"image":"b","n":0,"y":{"p":1}},"api":{"image":"a","ports":80,"env":{"p":1},"n":1}}"#),
    (BEFORE, r#".web |= (.image = "z" | del(.r))"#, r#"{"base":{"image":"z","ports":80},"web":{"image":"z","ports":80}}"#),
    (INNER, ".web |= (.i = .n.q | del(.r))", r#"{"x":{"p":1,"q":2},"base":{"n":{"q":2,"p":5}},"web":{"n":{"q":2,"p":5},"i":2}}"#),
    (WEB, ".web |= (.ports |= . + 1 | del(.env))", r#"{"base":{"image":"a","ports":81,"t":[5,6]},"web":{"ports":81,"t":[5,6],"image":"b","n":0},"api":{"image":"a","ports":81,"t":[5,6],"n":1}}"#),
    (NESTED, ".m |= (.n |= (.y = .w) | del(.r))", r#"{"a":{"z":1,"x":0},"b":{"z":2,"w":3},"base":{"n":{"z":1,"w":3,"x":0,"y":3}},"m":{"n":{"z":1,"w":3,"x":0,"y":3},"k":1}}"#),
    (NESTED, ".m |= (.n |= (del(.w) | .y = 9) | del(.r))", r#"{"a":{"z":1,"x":0},"b":{"z":2},"base":{"n":{"z":1,"x":0,"y":9}},"m":{"n":{"z":1,"x":0,"y":9},"k":1}}"#),
];

/// (document, filter, yq's stdout, ours): the body reads or deletes the overridden key, or has a step
/// that is no plain key, and still runs over the mapping's copy.
#[rustfmt::skip]
const STILL_DIVERGENT: &[(&str, &str, &str, &str)] = &[
    (WEB, ".web |= (.ports = 1 | del(.image))", r#"{"base":{"image":"a","ports":1,"env":{"p":1},"t":[5,6]},"web":{"image":"a","ports":1,"env":{"p":1},"t":[5,6],"n":0},"api":{"image":"a","ports":1,"env":{"p":1},"t":[5,6],"n":1}}"#, r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"ports":1,"env":{"p":1},"t":[5,6],"n":0},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".web |= (.n = .image | del(.ports))", r#"{"base":{"image":"a","env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"b","n":"b"},"api":{"image":"a","env":{"p":1},"t":[5,6],"n":1}}"#, r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"b","n":"b"},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (WEB, ".api |= (.n = .image | del(.image))", r#"{"base":{"ports":80,"env":{"p":1},"t":[5,6]},"web":{"ports":80,"env":{"p":1},"t":[5,6],"image":"b","n":0},"api":{"ports":80,"env":{"p":1},"t":[5,6],"n":"a"}}"#, r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"ports":80,"env":{"p":1},"t":[5,6],"image":"b","n":0},"api":{"ports":80,"env":{"p":1},"t":[5,6],"n":"a"}}"#),
    (WEB, ".web |= (.n = .t[0] | del(.ports))", r#"{"base":{"image":"a","env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"b","n":5},"api":{"image":"a","env":{"p":1},"t":[5,6],"n":1}}"#, r#"{"base":{"image":"a","ports":80,"env":{"p":1},"t":[5,6]},"web":{"env":{"p":1},"t":[5,6],"image":"b","n":5},"api":{"image":"a","ports":80,"env":{"p":1},"t":[5,6],"n":1}}"#),
    (NESTED, ".m |= (.n |= (.y = .z) | del(.r))", r#"{"a":{"z":1,"x":0},"b":{"z":2,"w":3},"base":{"n":{"z":1,"w":3,"x":0,"y":2}},"m":{"n":{"z":1,"w":3,"x":0,"y":2},"k":1}}"#, r#"{"a":{"z":1,"x":0},"b":{"z":2,"w":3},"base":{"n":{"z":1,"w":3,"x":0,"y":0},"r":1},"m":{"n":{"z":1,"w":3,"x":0,"y":1},"k":1}}"#),
    (NESTED, ".m |= (.n |= .z | del(.r))", r#"{"a":{"z":1,"x":0},"b":{"z":2,"w":3},"base":{"n":2},"m":{"n":2,"k":1}}"#, r#"{"a":{"z":1,"x":0},"b":{"z":2,"w":3},"base":{"n":{"z":1,"w":3,"x":0,"y":0},"r":1},"m":{"n":1,"k":1}}"#),
    (NESTED, ".m |= (.n |= (.y = 1 | del(.z)) | del(.r))", r#"{"a":{"z":1,"x":0},"b":{"w":3},"base":{"n":{"w":3,"z":1,"x":0,"y":1}},"m":{"n":{"w":3,"z":1,"x":0,"y":1},"k":1}}"#, r#"{"a":{"z":1,"x":0},"b":{"z":2,"w":3},"base":{"n":{"z":1,"w":3,"x":0,"y":0},"r":1},"m":{"n":{"w":3,"x":0,"y":1},"k":1}}"#),
    (NESTED, ".m |= (.n |= (.z += 1) | del(.r))", r#"{"a":{"z":1,"x":0},"b":{"z":3,"w":3},"base":{"n":{"z":1,"w":3,"x":0,"y":0}},"m":{"n":{"z":1,"w":3,"x":0,"y":0},"k":1}}"#, r#"{"a":{"z":1,"x":0},"b":{"z":2,"w":3},"base":{"n":{"z":1,"w":3,"x":0,"y":0},"r":1},"m":{"n":{"z":2,"w":3,"x":0,"y":0},"k":1}}"#),
    (INNER, ".web |= (.n |= (.q = .p) | del(.r))", r#"{"x":{"p":1,"q":5},"base":{"n":{"q":5,"p":5}},"web":{"n":{"q":5,"p":5},"i":0}}"#, r#"{"x":{"p":1,"q":2},"base":{"n":{"q":2,"p":5},"r":1},"web":{"n":{"q":5,"p":5},"i":0}}"#),
];

#[test]
fn test_a_body_that_does_not_name_the_overridden_key_runs_on_the_source_6838() -> Result<()> {
    for (document, filter, want) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*want, 0), "{filter}");
    }
    Ok(())
}

#[test]
fn test_a_body_that_names_the_overridden_key_changes_only_the_copy_6838() -> Result<()> {
    for (document, filter, yq, ours) in STILL_DIVERGENT {
        let (stdout, code) = run_yq_stdin(filter, document, JSON)?;
        assert_eq!((stdout.trim_end(), code), (*ours, 0), "{filter}");
        assert_ne!(ours, yq, "{filter} now matches yq: move the row to ROWS");
    }
    Ok(())
}

/// The merge keys, the override and the comments stay.
#[test]
fn test_the_yaml_beside_an_override_6838() -> Result<()> {
    let document = "base: &base {image: a, ports: 80, env: 1, t: 2} # b\nweb:\n  <<: *base\n  image: b # own\napi:\n  <<: *base\n";
    for (filter, want) in [
        (
            ".web |= (.ports = 1 | del(.env))",
            "base: &base {image: a, ports: 1, t: 2} # b\nweb:\n  !!merge <<: *base\n  image: b # own\napi:\n  !!merge <<: *base\n",
        ),
        (
            "(.web, .api) |= (.ports += 1 | del(.t))",
            "base: &base {image: a, ports: 82, env: 1} # b\nweb:\n  !!merge <<: *base\n  image: b # own\napi:\n  !!merge <<: *base\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, document, &[])?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
