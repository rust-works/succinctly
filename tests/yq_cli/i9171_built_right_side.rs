//! #9171: a construction an assignment writes, whose slots iterate, build or compute from the
//! document's nodes (`.b = [.u[] | {"n": .name}]`), takes the comments and quoting of the nodes it
//! reads and none of the ones that were at its place. Every expected value is captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = r#"u:
  - name: "x" # n1
    age: 1 # a1
    tags: [p, "q"] # t1
  - name: y # n2
    age: 2
  - age: 3 # a3
"#;

/// What `.b` holds before the write, in the documents that have one.
const OLD: &str = "b:\n  # h0\n  - p # o0\n  # h1\n  - q # o1\n";

fn check(doc: &str, filter: &str, want: &str) -> Result<()> {
    let got = run_yq_stdin(filter, doc, &[])?;
    assert_eq!(got, (want.to_string(), 0), "{filter} on {doc:?}");
    Ok(())
}

#[test]
fn built_right_side_takes_its_own_nodes_comments_9171() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (".b = [.u[].name]", "  - \"x\" # n1\n  - y # n2\n"),
        (".b = [.u[] | select(.age > 1) | .age]", "  - 2\n  - 3 # a3\n"),
        (".b = [.u[] | {\"n\": .name}]", "  - n: \"x\" # n1\n  - n: y # n2\n"),
        (".b = [.u[] | {\"n\": .name, \"k\": .age + 1}]", "  - n: \"x\" # n1\n    k: 2 # a1\n  - n: y # n2\n    k: 3\n  - k: 4 # a3\n"),
        (".b = [.u[].age + 1]", "  - 2 # a1\n  - 3\n  - 4 # a3\n"),
        (".b = [.u[0].age + 1, 5]", "  - 2 # a1\n  - 5\n"),
        (".b = [.u[] | [.name, .age]]", "  - - \"x\" # n1\n    - 1 # a1\n  - - y # n2\n    - 2\n  - - 3 # a3\n"),
        (".b = [.u[0].tags[] | {\"v\": .}]", "  - v: p\n  - v: \"q\"\n"),
        (".b = [.u[] | {\"o\": {\"n\": .name}, \"l\": 7}]", "  - o:\n      n: \"x\" # n1\n    l: 7\n  - o:\n      n: y # n2\n    l: 7\n  - l: 7\n"),
        (".b = (.u | map({\"n\": .name}))", "  - n: \"x\" # n1\n  - n: y # n2\n"),
        (".b = [{\"k\": .u[0].age}, 5]", "  - k: 1 # a1\n  - 5\n"),
    ];
    for (filter, built) in rows {
        let want = format!("{DOC}b:\n{built}");
        check(DOC, filter, &want)?;
        check(&format!("{DOC}{OLD}"), filter, &want)?;
    }
    Ok(())
}

/// Past 1000 slots the items print plain, where yq keeps the comments.
#[test]
fn built_right_side_is_followed_up_to_a_limit_9171() -> Result<()> {
    for (items, comment) in [(1000, " # c"), (1001, "")] {
        let doc = format!("u:\n{}", "  - x: 1 # c\n".repeat(items));
        for (filter, item) in [
            (".b = [.u[].x + 1]", "  - 2"),
            (".b = [.u[].x]", "  - 1"),
            (".b = [.u[] | {\"k\": .x}]", "  - k: 1"),
        ] {
            let built = format!("{item}{comment}\n").repeat(items);
            check(&doc, filter, &format!("{doc}b:\n{built}"))?;
        }
    }
    Ok(())
}

#[test]
fn built_right_side_at_other_targets_9171() -> Result<()> {
    let nested = format!("{DOC}b:\n  c:\n    - 2 # a1\n    - 3\n    - 4 # a3\nz: 2\n");
    let mapping = "a: 1 # ca\ng:\n  # h\n  k: old # oc\n  m: 1 # mc\n";
    #[rustfmt::skip]
    let rows = [
        (DOC, ".b.c = [.u[].age + 1] | .z = 2", nested.as_str()),
        // The sequence the construction reads is the one it replaces.
        (DOC, ".u = [.u[] | {\"n\": .name}]", "u:\n  - n: \"x\" # n1\n  - n: y # n2\n"),
        // A literal and a nested construction are new nodes.
        (mapping, ".g = {\"k\": 5, \"m\": .a}", "a: 1 # ca\ng:\n  k: 5\n  m: 1 # ca\n"),
        (mapping, ".g = {\"k\": {\"z\": .a}}", "a: 1 # ca\ng:\n  k:\n    z: 1 # ca\n"),
        (mapping, ".g = {\"k\": .a + 1}", "a: 1 # ca\ng:\n  k: 2 # ca\n"),
        ("a: &x 1\nl: [*x, 2]\n", ".c = [.l[] | {\"v\": .}]", "a: &x 1\nl: [*x, 2]\nc:\n  - v: *x\n  - v: 2\n"),
    ];
    for (doc, filter, want) in rows {
        check(doc, filter, want)?;
    }
    Ok(())
}
