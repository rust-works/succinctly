//! #2651: `*=` keeps what its nodes carry when the right side reads a variable, when the target is
//! iterated, and beside other stages (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = r#"defaults: # df
  # ih
  image: "nginx" # ic
  port: 80 # pc
  env:
    A: "1" # ac
d: "s" # dc
n: 2 # nc
root: 1 # rc
g:
  # kh
  k: 'q' # kc
  port: 1 # gp
services:
  web: # wc
    port: 8080 # wp
    # xh
    x: 'y' # xc
    env:
      B: 2 # bc
  db:
    y: 1 # yc
items:
  - port: 1 # i1
    on: true
  - z: 2 # i2
last: 1
"#;

/// The defaults as they are appended to a mapping of `items` or `services`.
const ADDED: &str = "    # ih\n    image: \"nginx\" # ic\n";

/// Runs `filter` on [`DOC`] and expects it with each text replaced once, which has to read back.
fn check(filter: &str, edits: &[(&str, &str)]) -> Result<()> {
    let mut want = DOC.to_string();
    for (old, new) in edits {
        assert_eq!(want.matches(old).count(), 1, "{filter}: {old}");
        want = want.replacen(old, new, 1);
    }
    let (out, code) = run_yq_stdin(filter, DOC, &[])?;
    assert_eq!((out, code), (want.clone(), 0), "{filter}");
    assert_eq!(
        run_yq_stdin(".", &want, &["-o=json"])?.1,
        0,
        "{filter}: read back"
    );
    Ok(())
}

const GP: &str = "  port: 1 # gp\n";
const GP_N: &str = "  port: 1 # gp\n  n: \"s\" # dc\n";
const GP_DEFAULTS: &str =
    "  port: 80 # pc\n  # ih\n  image: \"nginx\" # ic\n  env:\n    A: \"1\" # ac\n";
const DEFAULTS: &str = "defaults: # df\n  # ih\n  image: \"nginx\" # ic\n  port: 80 # pc\n  env:\n    A: \"1\" # ac\nd:";
const LAST: &str = "last: 1\n";

#[test]
fn a_merge_reads_a_variable_as_its_node_2651() -> Result<()> {
    check(".d as $x | .g *= {\"n\": $x}", &[(GP, GP_N)])?;
    check(
        ".d as $x | .g *= {\"k\": $x}",
        &[("k: 'q' # kc", "k: 's' # dc")],
    )?;
    check(
        ".d as $x | .g *=? {\"k\": $x, \"n\": $x}",
        &[("k: 'q' # kc", "k: 's' # dc")],
    )?;
    check(".defaults as $d | .g *= $d", &[(GP, GP_DEFAULTS)])?;
    check(". as $r | .g *= $r.defaults", &[(GP, GP_DEFAULTS)])?;
    check(
        ".d as $x | . *= {\"root\": $x}",
        &[("root: 1 # rc", "root: \"s\" # dc")],
    )?;
    check(".n as $x | .g.port *= $x", &[(GP, "  port: 2 # gp\n")])
}

#[test]
fn a_merge_beside_other_stages_keeps_its_nodes_2651() -> Result<()> {
    let q = (LAST, "last: 1\nq: 1\n");
    check(".d as $x | .q = 1 | .g *= {\"n\": $x}", &[(GP, GP_N), q])?;
    check(".q = 1 | .d as $x | .g *= {\"n\": $x}", &[(GP, GP_N), q])?;
    check(
        ".q = 1 | .g *= {\"n\": {\"z\": .d}, \"o\": [.d]}",
        &[
            (
                GP,
                "  port: 1 # gp\n  n:\n    z: \"s\" # dc\n  o:\n    - \"s\" # dc\n",
            ),
            q,
        ],
    )?;
    check(
        ".g *= .defaults | del(.defaults)",
        &[(DEFAULTS, "d:"), (GP, GP_DEFAULTS)],
    )?;
    check(
        ".defaults as $d | .g *= $d | del(.defaults)",
        &[(DEFAULTS, "d:"), (GP, GP_DEFAULTS)],
    )?;
    check(
        ".g *= {\"n\": .d} | del(.d, .root)",
        &[
            ("d: \"s\" # dc\nn", "n"),
            ("root: 1 # rc\n", ""),
            (GP, GP_N),
        ],
    )?;
    check(
        "del(.root) | .g *= {\"n\": .d}",
        &[("root: 1 # rc\n", ""), (GP, GP_N)],
    )
}

#[test]
fn a_merge_into_each_node_keeps_its_nodes_2651() -> Result<()> {
    check(
        ".services[] *= {\"n\": .d}",
        &[
            ("      B: 2 # bc\n", "      B: 2 # bc\n    n: \"s\" # dc\n"),
            ("    y: 1 # yc\n", "    y: 1 # yc\n    n: \"s\" # dc\n"),
        ],
    )?;
    let web = format!("      B: 2 # bc\n      A: \"1\" # ac\n{ADDED}");
    let db = format!("    y: 1 # yc\n{ADDED}    port: 80 # pc\n    env:\n      A: \"1\" # ac\n");
    let merged = [
        ("    port: 8080 # wp\n", "    port: 80 # pc\n"),
        ("      B: 2 # bc\n", web.as_str()),
        ("    y: 1 # yc\n", db.as_str()),
    ];
    check(".services[] *= .defaults", &merged)?;
    check(".defaults as $d | .services[] *= $d", &merged)?;
    let [port, web, db] = merged;
    check(
        ".defaults as $d | .services[] *= $d | del(.defaults)",
        &[(DEFAULTS, "d:"), port, web, db],
    )?;
    check(
        ".items[] *= {\"n\": .d}",
        &[
            ("    on: true\n", "    on: true\n    n: \"s\" # dc\n"),
            ("  - z: 2 # i2\n", "  - z: 2 # i2\n    n: \"s\" # dc\n"),
        ],
    )?;
    check(
        "(.items[] | select(.on)) *= {\"port\": .d}",
        &[("- port: 1 # i1", "- port: \"s\" # dc")],
    )?;
    check(
        "(.services[] | select(.port == 8080)) *= {\"port\": .n}",
        &[("port: 8080 # wp", "port: 2 # nc")],
    )?;
    check(
        "(.services[] | select(.x)) |= . * {\"w\": .x}",
        &[("      B: 2 # bc\n", "      B: 2 # bc\n    w: 'y' # xc\n")],
    )
}

#[test]
fn a_bound_merge_leaves_an_alias_elsewhere_alone_2651() -> Result<()> {
    let doc = "b: &a {x: 1}\nc: *a\nd: 's' # dc\ng:\n  k: 1\n";
    let (out, code) = run_yq_stdin(".d as $x | .g *= {\"n\": $x}", doc, &[])?;
    assert_eq!((out, code), (format!("{doc}  n: 's' # dc\n"), 0));
    Ok(())
}

#[test]
fn a_merge_after_a_renamed_alias_keeps_the_alias_2651() -> Result<()> {
    let doc = "b: &b\n  d: 1 # dc\nc: *b # cc\nm:\n  r: 1 # rc\n";
    let want = "b: &b\n  d: 1 # dc\nm:\n  r: 1 # rc\n  n: 1\ny: *b # cc\n";
    for filter in [
        ".c as $v | .y = $v | del(.c) | .m *= {\"n\": 1}",
        ".c as $v | .y = $v | .m *= {\"n\": 1} | del(.c)",
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter}");
    }
    Ok(())
}
