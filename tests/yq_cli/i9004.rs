//! #9004: a write that replaces an alias with a node of equal value detaches it. The alias table
//! tells shared nodes apart by value, so after `.c = {"d": 1, "e": 2}` over `b: &b {d: 1, e: 2}` /
//! `c: *b` a later `.c.d = 9` still went through `c` onto `b`, and a later `.b.d = 9` was mirrored
//! into `c`. yq decides by the node written: a new node (a literal, a construction, a copy of a node
//! that is no alias, such as `.b` or `.b + {}`) replaces the alias, while an alias node read from
//! the document keeps it (`.c = .c`, `.c |= .`, `.c |= . + {}`, which yq discards) or links the
//! target to that anchor (`.c = 5 | .c = .c2`, `.x = .c`). Every row is captured from yq v4.53.3
//! as `yq -o=json -I0 FILTER` over the document it names.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

use crate::run_yq_stdin;

const MAP: &str = "b: &b\n  d: 1\n  e: 2\nc: *b\n";
const EXT_MAP: &str = "b: &x {k: 1}\nm:\n  p: *x\n  q: *x\n";

/// The document a row names.
fn doc(name: &str) -> &'static str {
    match name {
        "map" => MAP,
        "two" => "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\n",
        "scalar" => "a: &x 1\nb: *x\n",
        "relink" => "b: &b\n  d: 1\n  e: 2\nc: *b\nc2: *b\nx: 5\n",
        other => panic!("no document {other}"),
    }
}

/// `document: filter -> yq's output`, one row a line.
const ROWS: &str = r#"
map: .c = {"d": 1, "e": 2} | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c = {"d": 1, "e": 2} | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":1,"e":2}}
map: .c = {"d": 1, "e": 2} | .c.d = 9 | .b.e = 7 -> {"b":{"d":1,"e":7},"c":{"d":9,"e":2}}
map: .c = .b | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c = (.b | .) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: (.c, .b.d) = 9 -> {"b":{"d":9,"e":2},"c":9}
map: .c |= {"d": 1, "e": 2} | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c |= {"d": .d, "e": .e} | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c |= ({"d": 1} + {"e": 2}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c |= (. as $v | {"d": 1, "e": 2}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c = {"d": 1, "e": 2} | .c |= (.d = 9) -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
map: .c = {"d": 1, "e": 3} | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":3}}
map: .c = [1] | .b.d = 9 -> {"b":{"d":9,"e":2},"c":[1]}
map: .c = -1 | .b.d = 9 -> {"b":{"d":9,"e":2},"c":-1}
map: .c = "\(.b.d)" | .b.d = 9 -> {"b":{"d":9,"e":2},"c":"1"}
map: .c = (.b.d == 1) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":true}
map: .c = (true and true) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":true}
map: .c = (false or true) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":true}
map: .c = (true | not) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":false}
map: .c |= ("x" | @base64) | .b.d = 9 -> {"b":{"d":9,"e":2},"c":"eA=="}
map: .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c = .c | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c = (.c | .) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c = .c | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c |= . | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c |= . | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c |= . + {} | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c |= . + {"e": 2} | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c += {} | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c |= (.d = 1) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
map: .c as $x | .c = $x | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2}}
two: .c = .c2 | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
two: .c = .c2 | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2}}
scalar: .b = 1 | .a = 2 -> {"a":2,"b":1}
scalar: .b |= 1 | .a = 2 -> {"a":2,"b":1}
relink: .c = 5 | .c = .c2 | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
relink: .c = 5 | .c = .c2 | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
relink: .c = {"d": 1, "e": 2} | .c = .c2 | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
relink: .x = .c | .x.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":{"d":9,"e":2}}
relink: .x = .c | .b.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":{"d":9,"e":2}}
relink: .x = .b | .x.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":1,"e":2},"c2":{"d":1,"e":2},"x":{"d":9,"e":2}}
relink: .c = .b + {} | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
relink: .c = .b * {} | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
relink: .c = .c + {} | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
relink: .c = .c2 + {} | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
relink: .c = (.b // 1) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
relink: .c = (.c // 1) | .c.d = 9 -> {"b":{"d":9,"e":2},"c":{"d":9,"e":2},"c2":{"d":9,"e":2},"x":5}
relink: .c = ({"d": 1, "e": 2} // 1) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
relink: .c = (.c, {"d": 1, "e": 2}) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
relink: .c = ({"d": 1, "e": 2}, .c) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
relink: .c |= ({"x": {"d": 1, "e": 2}} | .x) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
relink: .c = ([{"d": 1, "e": 2}] | .[0]) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2},"c2":{"d":1,"e":2},"x":5}
map: .c = ([{"d": 1, "e": 2}, 1] | .[0]) | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
relink: .c = 5 | .c.d = 9 -> {"b":{"d":1,"e":2},"c":5,"c2":{"d":1,"e":2},"x":5}
"#;

#[test]
fn test_yq_equal_value_rebind_detaches_alias_9004() -> Result<()> {
    for row in ROWS.trim().lines() {
        let (name, rest) = row.split_once(": ").expect("a document name");
        let (filter, want) = rest.rsplit_once(" -> ").expect("an output");
        let (out, code) = run_yq_stdin(filter, doc(name), &["-o=json", "-I0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter} over {name}");
    }
    Ok(())
}

/// The same through `load`, the route #9004 was first reported on, and below it the subtree of a
/// loaded file whose two aliases name an anchor outside it (#8281's external-anchor groups):
/// `filter -> yq's output`, one row a line.
const LOAD_ROWS: &str = r#"
load("map.yaml") | .c = {"d": 1, "e": 2} | .c.d = 9 -> {"b":{"d":1,"e":2},"c":{"d":9,"e":2}}
load("ext_map.yaml") | .m | .p = {"k": 1} | .q.k = 9 -> {"p":{"k":1},"q":{"k":9}}
load("ext_map.yaml") | .m | .p = {"k": 1} | .p.k = 9 -> {"p":{"k":9},"q":{"k":1}}
load("ext_map.yaml") | .m | .p = .p | .q.k = 9 -> {"p":{"k":9},"q":{"k":9}}
load("ext_map.yaml") | .m | .p = .q | .p.k = 9 -> {"p":{"k":9},"q":{"k":9}}
load("ext_map.yaml") | .m | .p |= {"k": 2} | .q.k = 9 -> {"p":{"k":2},"q":{"k":9}}
load("ext_map.yaml") | .m | .r = .p | .r.k = 9 -> {"p":{"k":9},"q":{"k":9},"r":{"k":9}}
load("ext_map.yaml") | .m | .p = 5 | .p = .q | .p.k = 9 -> {"p":{"k":9},"q":{"k":9}}
"#;

#[test]
fn test_yq_equal_value_rebind_detaches_loaded_alias_9004() -> Result<()> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("map.yaml"), MAP)?;
    std::fs::write(dir.path().join("ext_map.yaml"), EXT_MAP)?;
    for row in LOAD_ROWS.trim().lines() {
        let (filter, want) = row.rsplit_once(" -> ").expect("an output");
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-o=json", "-I0", filter, "map.yaml"])
            .current_dir(dir.path())
            .output()?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?.trim_end(),
                output.status.code()
            ),
            (want, Some(0)),
            "{filter}"
        );
    }
    Ok(())
}
