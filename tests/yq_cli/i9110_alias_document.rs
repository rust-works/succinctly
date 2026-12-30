//! #9110: `parent` (and `root`) after a write behind a navigation, in a document with an alias. The
//! write was lost, so `-i` saved the file without it, and the aliases were written out. Every
//! expected output was captured from yq v4.53.3.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_yq_files, run_yq_stdin};

const DOC: &str = "\
# top
x-env: &env
  A: 1
services:
  - name: web # w
    port: 80
    env: *env
  - name: db
    port: 1
    env: *env
";

/// `DOC` with each `(from, to)` replaced once.
fn doc_with(changes: &[(&str, &str)]) -> String {
    changes.iter().fold(DOC.to_string(), |doc, (from, to)| {
        assert!(doc.contains(from), "{from}");
        doc.replacen(from, to, 1)
    })
}

#[test]
fn test_9110_the_document_shows_the_write_and_keeps_its_aliases() -> Result<()> {
    let web = doc_with(&[("port: 80", "port: 9")]);
    let db = doc_with(&[("port: 1\n", "port: 9\n")]);
    let shared = doc_with(&[("A: 1", "A: 5")]);
    for (filter, want) in [
        (".services[0] | .port = 9 | parent(2)", web.clone()),
        (".services[0] | .port = 9 | root", web.clone()),
        (".services[0] | .port = 9 | parent | parent", web.clone()),
        (".services[0] | .port |= 9 | root", web.clone()),
        (
            ".services[0] | del(.port) | parent(2)",
            doc_with(&[("    port: 80\n", "")]),
        ),
        (
            ".services[1] | .port += 1 | parent(2)",
            doc_with(&[("port: 1\n", "port: 2\n")]),
        ),
        (
            ".services[0] | .port = 9 | .name = \"n\" | root",
            doc_with(&[("port: 80", "port: 9"), ("name: web", "name: n")]),
        ),
        // Through the alias, onto the anchor's node.
        (".services[0].env | .A = 5 | parent(3)", shared.clone()),
        (".services[0] | .env.A = 5 | root", shared.clone()),
        (".x-env | .A = 5 | parent", shared.clone()),
        // The alias itself is replaced.
        (
            ".services[0] | .env = 5 | parent(2)",
            doc_with(&[("env: *env", "env: 5")]),
        ),
        // Behind a `select`.
        (
            ".services[] | select(.name == \"db\") | .port = 9 | parent(2)",
            db.clone(),
        ),
        (
            ".services[] | select(.name == \"db\") | .port = 9 | root",
            db.clone(),
        ),
        (
            ".services[] | select(.name == \"zz\") | .port = 9 | root",
            String::new(),
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

/// Shapes that keep the earlier route, because the one above answers them differently from yq.
#[test]
fn test_9110_shapes_left_alone_keep_their_answers() -> Result<()> {
    let items = "l:\n  - &i {n: a, p: 1, e: {A: 1}}\n  - {n: b, p: 2}\n  - *i\n";
    let merge = "b: &b\n  p: 1\nl:\n  - <<: *b\n    n: a\n";
    for (doc, filter, want) in [
        // An array built of what is read keeps its comments and anchors.
        (
            DOC,
            ".services[0] | .port = 9 | parent | [.[].name]",
            "- web # w\n- db\n",
        ),
        (
            DOC,
            ".services[0] | .port = 9 | root | [.[\"x-env\"]]",
            "- &env\n  A: 1\n",
        ),
        // `..` in the path of the write, below a node that is not there.
        (
            DOC,
            ".nope | (.. | select(. == 1)) = 5 | parent | length",
            "3\n",
        ),
        // `path` below an alias is that of the anchor.
        (
            items,
            ".l[].e | .q = \"x\" | path, (parent | path)",
            "- l\n- 0\n- e\n- l\n- 1\n- e\n- l\n- 0\n- e\n",
        ),
        // The node itself, created by the write.
        (
            items,
            ".l[7] | .p = 1 | select(parent | length > 1)",
            "p: 1\n",
        ),
        (items, ".l[7] | .p = 1 | parent(0)", "p: 1\n"),
        (merge, ".l[0] | .<<.p = 3 | parent | key", "l\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    for (filter, want) in [
        // yq drops an update that an alias itself is to take from its own value.
        (
            ".services[1] | .env += {\"Z\": 1} | parent | .[1].env",
            "{\"A\":1}\n",
        ),
        (
            ".services[1] | .env += {\"Z\": 1} | parent",
            "[{\"name\":\"web\",\"port\":80,\"env\":{\"A\":1}},{\"name\":\"db\",\"port\":1,\"env\":{\"A\":1}}]\n",
        ),
        (
            ".services[1].nope | del(.a) | parent",
            "{\"name\":\"db\",\"port\":1,\"env\":{\"A\":1},\"nope\":null}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I0"])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

/// Each write goes over the document once for each picked node, so many nodes are left alone.
#[test]
fn test_9110_a_select_that_picks_many_nodes_is_left_alone() -> Result<()> {
    let filter = ".l[] | select(.p == 1) | .p = 9 | parent";
    for (count, shown) in [(16, true), (17, false)] {
        let doc = format!("x: &x 1\ny: *x\nl:\n{}", "  - p: 1\n".repeat(count));
        let (out, code) = run_yq_stdin(filter, &doc, &[])?;
        assert_eq!(code, 0, "{count}");
        if shown {
            assert_eq!(out, "- p: 9\n".repeat(count * count), "{count}");
        } else {
            assert!(!out.contains('9'), "{count}: {out}");
        }
    }
    Ok(())
}

/// A write in a document with merge keys expands them, and would put `z` in place of `a` (#9310).
#[test]
fn test_9110_a_document_with_merge_keys_is_left_alone() -> Result<()> {
    let doc = "b: &b\n  n: x\nl:\n  - n: a\n    <<: *b\n";
    let (out, code) = run_yq_stdin(".b | .n = \"z\" | root", doc, &[])?;
    assert_eq!(code, 0);
    assert!(!out.contains('z'), "{out}");
    Ok(())
}

#[test]
fn test_9110_inplace_saves_the_write() -> Result<()> {
    let dir = TempDir::new()?;
    let path = dir.path().join("compose.yaml");
    std::fs::write(&path, DOC)?;
    let filter = ".services[0] | .port = 9 | parent(2)";
    let (_, err, code) = run_yq_files(filter, &[&path], &["-i"])?;
    assert_eq!(code, 0, "{err}");
    let want = doc_with(&[("port: 80", "port: 9")]);
    assert_eq!(std::fs::read_to_string(&path)?, want);
    Ok(())
}

#[test]
fn test_9110_a_select_that_asks_an_alias_is_left_alone() -> Result<()> {
    // yq compares no alias, so it writes nothing to the second item: ours must not either.
    let doc = "l:\n  - p: &p 80\n  - p: *p\n";
    let filter = ".l[] | select(.p == 80) | .q = 7 | root";
    let (out, code) = run_yq_stdin(filter, doc, &["-o=json", "-I0"])?;
    assert_eq!(code, 0);
    assert!(
        !out.contains("\"p\":80,\"q\":7},{\"p\":80,\"q\":7"),
        "{out}"
    );
    Ok(())
}
