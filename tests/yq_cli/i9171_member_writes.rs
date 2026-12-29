//! #9171: a construction an assignment writes, whose members write to the document's nodes
//! (`.b = [.u[] | .age += 1]`, `.b = [.u[] | del(.age)]`), takes those nodes' comments, quoting and
//! style, and none of the comments that were at its place. Every expected value is captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = r#"u:
  - name: "x" # n1
    age: 1 # a1
    tags: [p, "q"] # t1
  - {name: y, age: 2} # n2
  # h3
  - name: 'z'
    age: 3 # a3
"#;

/// What `.b` holds before the write, in the documents that have one.
const OLD: &str = "b:\n  # h0\n  - p # o0\n  # h1\n  - q # o1\n";

const LESS_AGE: &str =
    "  - name: \"x\" # n1\n    tags: [p, \"q\"] # t1\n  - {name: y} # n2\n  # h3\n  - name: 'z'\n";

const OLDER: &str = "  - name: \"x\" # n1\n    age: 2 # a1\n    tags: [p, \"q\"] # t1\n  - {name: y, age: 3} # n2\n  # h3\n  - name: 'z'\n    age: 4 # a3\n";

#[test]
fn members_that_write_keep_their_nodes_comments_9171() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (".b = [.u[] | .age += 1]", OLDER.to_string()),
        (".b = [.u[] | .age |= . + 1]", OLDER.to_string()),
        (".b = [(.u[] | .age += 1), {\"k\": 1}]", format!("{OLDER}  - k: 1\n")),
        (".b = [.u[] | del(.age)]", LESS_AGE.to_string()),
        (".b = (.u | map(del(.age)))", LESS_AGE.to_string()),
        (".b = [.u[] | del(.age)] | .z = 2", format!("{LESS_AGE}z: 2\n")),
        (".b = [.u[] | .age = 5]", "  - name: \"x\" # n1\n    age: 5 # a1\n    tags: [p, \"q\"] # t1\n  - {name: y, age: 5} # n2\n  # h3\n  - name: 'z'\n    age: 5 # a3\n".to_string()),
        (".b = [.u[] | .name |= \"k\"]", "  - name: \"k\" # n1\n    age: 1 # a1\n    tags: [p, \"q\"] # t1\n  - {name: k, age: 2} # n2\n  # h3\n  - name: 'k'\n    age: 3 # a3\n".to_string()),
        (".b = [.u[] | .age += 1 | del(.name)]", "  - age: 2 # a1\n    tags: [p, \"q\"] # t1\n  - {age: 3} # n2\n  # h3\n  - age: 4 # a3\n".to_string()),
        (".b = [.u[] | select(.age > 1) | .age += 1]", "  - {name: y, age: 3} # n2\n  # h3\n  - name: 'z'\n    age: 4 # a3\n".to_string()),
        (".b = [.u[0] | del(.tags[0])]", "  - name: \"x\" # n1\n    age: 1 # a1\n    tags: [\"q\"] # t1\n".to_string()),
        (".b = {\"o\": (.u[0] | del(.tags))}", "  o:\n    name: \"x\" # n1\n    age: 1 # a1\n".to_string()),
    ];
    for (filter, want) in rows {
        for doc in [DOC.to_string(), format!("{DOC}{OLD}")] {
            let (got, code) = run_yq_stdin(filter, &doc, &[])?;
            // The source itself is not compared: #9171 is about the copy.
            let built = got.split_once("\nb:\n").map(|(_, built)| built);
            assert_eq!(
                (built, code),
                (Some(want.as_str()), 0),
                "{filter} on {doc:?}"
            );
        }
    }
    Ok(())
}

#[test]
fn members_that_write_at_other_places_9171() -> Result<()> {
    let aliased = "a: &x 1\nc: *x\nu:\n  - n: 1\n    m: 2\n";
    #[rustfmt::skip]
    let rows = [
        // The items move over the ones the construction reads.
        (DOC, ".u = [.u[] | select(.age > 1) | .age += 1]", "u:\n  - {name: y, age: 3} # n2\n  # h3\n  - name: 'z'\n    age: 4 # a3\n".to_string()),
        (DOC, ".u = [.u[] | .age += 1]", format!("u:\n{OLDER}")),
        (aliased, ".b = [.u[] | del(.m)]", "a: &x 1\nc: *x\nu:\n  - n: 1\nb:\n  - n: 1\n".to_string()),
    ];
    for (doc, filter, want) in rows {
        assert_eq!(
            run_yq_stdin(filter, doc, &[])?,
            (want, 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// The items the construction keeps stand where others stood, or change to a value another held, so
/// no item may be told by its value.
#[test]
fn members_written_over_their_source_keep_their_own_comments_9171() -> Result<()> {
    const BLOCK: &str = "u:\n  - x: 5 # c0\n  - x: 2 # c1\n  - x: 9 # c2\n";
    const FLOW: &str = "u: [\n  {x: 5}, # c0\n  {x: 2} # c1\n  ]\n";
    #[rustfmt::skip]
    let rows = [
        (BLOCK, ".u = [.u[0,1] | .x -= 3]", "u:\n  - x: 2 # c0\n  - x: -1 # c1\n"),
        (BLOCK, ".u = [.u[1,0] | .x -= 3]", "u:\n  - x: -1 # c1\n  - x: 2 # c0\n"),
        (BLOCK, ".u = [.u[0,1] | .x = 9]", "u:\n  - x: 9 # c0\n  - x: 9 # c1\n"),
        (BLOCK, ".u = [.u[] | select(.x < 9) | .x -= 3]", "u:\n  - x: 2 # c0\n  - x: -1 # c1\n"),
        (BLOCK, ".u = [(.u[2] | .x = 2), (.u[1] | .x = 7)]", "u:\n  - x: 2 # c2\n  - x: 7 # c1\n"),
        (BLOCK, ".u = [(.u[2] | .x = 5), (.u[1] | .x = 9)]", "u:\n  - x: 5 # c2\n  - x: 9 # c1\n"),
        (BLOCK, ".u = [(.u[0] | .x = 9), (.u[1] | .x = 5)]", "u:\n  - x: 9 # c0\n  - x: 5 # c1\n"),
        (BLOCK, ".u = [(.u[] | .x = 2), {\"k\": 1}]", "u:\n  - x: 2 # c0\n  - x: 2 # c1\n  - x: 2 # c2\n  - k: 1\n"),
        // A member that reads the node another one writes to is that node.
        (BLOCK, ".u = [(.u[2] | .x = 2), .u[0]]", "u:\n  - x: 2 # c2\n  - x: 5 # c0\n"),
        (BLOCK, ".u = [.u[0], (.u[0] | .x = 7)]", "u:\n  - x: 7 # c0\n  - x: 7 # c0\n"),
        (BLOCK, ".u = {\"n\": .u[1], \"o\": (.u[0] | .x = 7)}", "u:\n  n:\n    x: 2 # c1\n  o:\n    x: 7 # c0\n"),
        (FLOW, ".u = [.u[0,1] | .x -= 3]", "u: [{x: 2} # c0\n, {x: -1} # c1\n]\n"),
    ];
    for (doc, filter, want) in rows {
        assert_eq!(
            run_yq_stdin(filter, doc, &[])?,
            (want.to_string(), 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// Each member is replayed on its own node, so there is no limit on how many there are.
#[test]
fn members_that_write_have_no_limit_9171() -> Result<()> {
    let doc = format!("u:\n{}", "  - {x: 1, y: 'k'} # c\n".repeat(3000));
    let (got, code) = run_yq_stdin(".b = [.u[] | .x += 1]", &doc, &[])?;
    let item = "  - {x: 2, y: 'k'} # c\n".repeat(3000);
    assert!(got == format!("u:\n{item}b:\n{item}"), "the items differ");
    assert_eq!(code, 0);
    Ok(())
}
