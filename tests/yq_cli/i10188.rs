//! #10188: `pick` and `omit` took only the first output of a key list entry that has several without
//! a `.[]`, a `,` or a `select` in it: a wildcard, a bracket of several keys, `..`.
//!
//! Every row was captured from yq v4.53.3.

use crate::run_yq_stdin_with_stderr;
use anyhow::Result;

const DOC: &str = r#"m: {app: 1, apx: 2, c: 3}
n: {app: app, apx: c, c: 3, l1: [app, c], l2: [apx]}
t: {1: a, "1": b, 2: c, "2": d, k1: 1, k2: "2", k3: [1, "2"], k4: {x: 2, y: "1"}}
s: [10, 20, 30]
"#;

/// (filter, yq's `-o=json -I=0` output).
#[rustfmt::skip]
const ROWS: &[(&str, &str)] = &[
    // A wildcard, a bracket of several keys, `..` and `...`, named with `key` or read as keys.
    (".m | omit([.ap*|key])", r#"{"c":3}"#),
    (".m | pick([.ap*|key])", r#"{"app":1,"apx":2}"#),
    (".m | pick([.ap*?|key])", r#"{"app":1,"apx":2}"#),
    (".m | pick([.*|key])", r#"{"app":1,"apx":2,"c":3}"#),
    (r#".m | pick([.ap*|key, "c"])"#, r#"{"app":1,"apx":2,"c":3}"#),
    (r#".m | pick(["c"] + [.ap*|key])"#, r#"{"c":3,"app":1,"apx":2}"#),
    (".m | pick([.ap*|path|.[-1]])", r#"{"app":1,"apx":2}"#),
    (".m | pick([..|key])", r#"{"app":1,"apx":2,"c":3}"#),
    (".m | pick([...|key])", r#"{"app":1,"apx":2,"c":3}"#),
    (r#".n | pick([.["app","apx"]|key])"#, r#"{"app":"app","apx":"c"}"#),
    (r#".n | omit([.["app","apx"]|key])"#, r#"{"c":3,"l1":["app","c"],"l2":["apx"]}"#),
    (".n | pick([.ap*])", r#"{"app":"app","c":3}"#),
    (".n | omit([.ap*])", r#"{"apx":"c","l1":["app","c"],"l2":["apx"]}"#),
    (r#".n | pick([.["app","apx"]])"#, r#"{"app":"app","c":3}"#),
    (r#".n | pick([.ap* + ""])"#, r#"{"app":"app","c":3}"#),
    (r#".n | pick([.l*[0] + ""])"#, r#"{"app":"app","apx":"c"}"#),
    (".s | omit([.[0,1]|key])", "[30]"),
    (".m | pick([keys[0,1]])", r#"{"app":1,"apx":2}"#),
    (".m | pick([keys|.[0,1]])", r#"{"app":1,"apx":2}"#),
    // A step after the wildcard runs on each of its outputs.
    (".n | pick([.l*[]])", r#"{"app":"app","c":3,"apx":"c"}"#),
    (".n | pick([.l*|.[]])", r#"{"app":"app","c":3,"apx":"c"}"#),
    (r#".n | pick([.l*|.[]+""])"#, r#"{"app":"app","c":3,"apx":"c"}"#),
    (".n | pick([.l*|.[0]])", r#"{"app":"app","apx":"c"}"#),
    (".n | omit([.l*[0]])", r#"{"c":3,"l1":["app","c"],"l2":["apx"]}"#),
    (".n | pick([.l*|to_entries|.[0].value])", r#"{"app":"app","apx":"c"}"#),
    (r#".n | pick([.l*|length|"app"])"#, r#"{"app":"app","app":"app"}"#),
    (". as $d | .n | pick([$d.n.l*[]])", r#"{"app":"app","c":3,"apx":"c"}"#),
    (".m | pick([.ap*|[key]|.[0]])", r#"{"app":1,"apx":2}"#),
    // The keys keep their type: `1` is not `"1"`.
    (".t | pick([.k*])", r#"{"1":"a","2":"d"}"#),
    (".t | omit([.k*])", r#"{"1":"b","2":"c","k1":1,"k2":"2","k3":[1,"2"],"k4":{"x":2,"y":"1"}}"#),
    (r#".t | pick([.["k1","k2"]])"#, r#"{"1":"a","2":"d"}"#),
    (".t | pick([.k3[0,1]])", r#"{"1":"a","2":"d"}"#),
    (".t | omit([.k3.[0,1]])", r#"{"1":"b","2":"c","k1":1,"k2":"2","k3":[1,"2"],"k4":{"x":2,"y":"1"}}"#),
    (".t | pick([.k4.*])", r#"{"2":"c","1":"b"}"#),
    (r#".t | pick([.k4["x","y"]])"#, r#"{"2":"c","1":"b"}"#),
    (r#".t | pick([{"x": .k1, "y": .k2}.*])"#, r#"{"1":"a","2":"d"}"#),
    (".t | pick([(.k3, [2])|.[]])", r#"{"1":"a","2":"d","2":"c"}"#),
    (".t | pick([(.k3, [2])[]])", r#"{"1":"a","2":"d","2":"c"}"#),
    (".t | pick([[.k*][0,1]])", r#"{"1":"a","2":"d"}"#),
    (".t | pick([[.k*][:2]|.[]])", r#"{"1":"a","2":"d"}"#),
    (".t.k3 as $k | .t | pick([$k[0,1]])", r#"{"1":"a","2":"d"}"#),
    // One key is still one key, and a list that is not in brackets is the first output alone.
    (".m | pick([.app|key])", r#"{"app":1}"#),
    (".t | pick([[.k*][0]])", r#"{"1":"a"}"#),
    (".t | pick([(.k3|reverse)[0]])", r#"{"2":"d"}"#),
    (".t | pick([.k3|reverse|.[0]])", r#"{"2":"d"}"#),
    (".t | omit(.k3)", r#"{"1":"b","2":"c","k1":1,"k2":"2","k3":[1,"2"],"k4":{"x":2,"y":"1"}}"#),
    (".n | pick(.l*)", r#"{"app":"app","c":3}"#),
    (". as $d | .n | pick($d | .n.l*)", r#"{"app":"app","c":3}"#),
    // A key or a bound in a later stage reads that stage's input, not the mapping.
    (".n | pick([.l1|.[length - 1]])", r#"{"c":3}"#),
    (".n | pick(.l1|.[(length - 1):])", r#"{"c":3}"#),
    (".n | pick([.l1|.[(length - 1):]|.[0]])", r#"{"c":3}"#),
];

fn check(filter: &str, doc: &str, args: &[&str], expected: &str) -> Result<()> {
    let (stdout, stderr, status) = run_yq_stdin_with_stderr(filter, doc, args)?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), status),
        (expected, "", 0),
        "{filter} {args:?}"
    );
    Ok(())
}

#[test]
fn key_lists_keep_every_output_10188() -> Result<()> {
    for &(filter, expected) in ROWS {
        check(filter, DOC, &["-o=json", "-I=0"], &format!("{expected}\n"))?;
    }
    Ok(())
}

/// `|=`, which keeps the comments, and the same under `ea`.
#[test]
fn updates_keep_every_output_10188() -> Result<()> {
    let doc =
        "m: {app: 1, apx: 2, c: 3} # keep\nt: {1: a, \"1\": b, k1: 1, k2: \"1\"}\ns: [1, 2, 3]\n";
    for (filter, yaml, json) in [
        (
            ".m |= omit([.ap*|key])",
            "m: {c: 3} # keep\nt: {1: a, \"1\": b, k1: 1, k2: \"1\"}\ns: [1, 2, 3]\n",
            r#"{"m":{"c":3},"t":{"1":"a","1":"b","k1":1,"k2":"1"},"s":[1,2,3]}"#,
        ),
        (
            ".m |= pick([.ap*|key])",
            "m: {app: 1, apx: 2} # keep\nt: {1: a, \"1\": b, k1: 1, k2: \"1\"}\ns: [1, 2, 3]\n",
            r#"{"m":{"app":1,"apx":2},"t":{"1":"a","1":"b","k1":1,"k2":"1"},"s":[1,2,3]}"#,
        ),
        (
            r#".m |= omit([.["app","apx"]|key])"#,
            "m: {c: 3} # keep\nt: {1: a, \"1\": b, k1: 1, k2: \"1\"}\ns: [1, 2, 3]\n",
            r#"{"m":{"c":3},"t":{"1":"a","1":"b","k1":1,"k2":"1"},"s":[1,2,3]}"#,
        ),
        (
            ".m |= pick([..|key])",
            "m: {app: 1, apx: 2, c: 3} # keep\nt: {1: a, \"1\": b, k1: 1, k2: \"1\"}\ns: [1, 2, 3]\n",
            r#"{"m":{"app":1,"apx":2,"c":3},"t":{"1":"a","1":"b","k1":1,"k2":"1"},"s":[1,2,3]}"#,
        ),
        (
            ".t |= pick([.k*])",
            "m: {app: 1, apx: 2, c: 3} # keep\nt: {1: a, \"1\": b}\ns: [1, 2, 3]\n",
            r#"{"m":{"app":1,"apx":2,"c":3},"t":{"1":"a","1":"b"},"s":[1,2,3]}"#,
        ),
        (
            ".s |= omit([.[0,1]|key])",
            "m: {app: 1, apx: 2, c: 3} # keep\nt: {1: a, \"1\": b, k1: 1, k2: \"1\"}\ns: [3]\n",
            r#"{"m":{"app":1,"apx":2,"c":3},"t":{"1":"a","1":"b","k1":1,"k2":"1"},"s":[3]}"#,
        ),
    ] {
        check(filter, doc, &[], yaml)?;
        check(filter, doc, &["ea", "-o=json", "-I=0"], &format!("{json}\n"))?;
    }
    Ok(())
}

/// A list that raises after its first key is an error, in yq with no output
/// (`cannot convert node value [k] at path t.a2 of tag !!str to number`).
#[test]
fn a_list_that_raises_late_is_an_error_10188() -> Result<()> {
    for filter in [
        ".t | pick([.a*|tonumber])",
        ".t |= omit([.a*|tonumber])",
        ".t | pick([.[]|tonumber])",
    ] {
        let (stdout, stderr, status) =
            run_yq_stdin_with_stderr(filter, "t: {a1: 1, a2: k}\n", &[])?;
        assert_eq!((stdout.as_str(), status), ("", 1), "{filter}: {stderr}");
        assert!(
            stderr.contains("cannot be parsed as a number"),
            "{filter}: {stderr}"
        );
    }
    Ok(())
}
