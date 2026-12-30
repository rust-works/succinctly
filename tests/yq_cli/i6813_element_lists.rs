//! #6813: the results of a `PATH[]` fan-out that builds an array of a node's own elements
//! (`[.containers[].image]`) are written as they are produced too. What is printed is what it was:
//! every expected output is a live capture from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ITEMS: &str = "items:
  - name: 'web' # front
    tags: [a, \"b\"] # two
    containers:
      # first
      - name: c1
        image: \"nginx:1\" # pinned
        ports: [{port: 0x50}, {port: 443}]
      - {name: c2, image: 'redis'}
  - name: job
    tags: []
    containers:
      - name: c3
        ports: ~
  - name: \"none\" # last
";

const IMAGES: &str = ".items[] | {\"n\": .name, \"i\": [.containers[].image]}";

const JSON: &[&str] = &["-o", "json", "-I0"];

fn check(filter: &str, input: &str, flags: &[&str], want: &str, want_code: i32) -> Result<()> {
    let (out, err, code) = run_yq_stdin_with_stderr(filter, input, flags)?;
    assert_eq!(
        (out.as_str(), code),
        (want, want_code),
        "{filter} {flags:?} | {input}: {err}"
    );
    Ok(())
}

#[test]
fn arrays_of_elements_match_yq_6813() -> Result<()> {
    let plain = "n: 'web' # front\ni:\n  - \"nginx:1\" # pinned\n  - 'redis'\nn: job\ni:\n  - null\nn: \"none\" # last\ni: []\n";
    check(IMAGES, ITEMS, &[], plain, 0)?;
    check(IMAGES, ITEMS, &["-e"], plain, 0)?;
    check(
        IMAGES,
        ITEMS,
        &["-P"],
        "n: web # front\ni:\n  - nginx:1 # pinned\n  - redis\nn: job\ni:\n  - null\nn: none # last\ni: []\n",
        0,
    )?;
    check(
        IMAGES,
        ITEMS,
        &["-0"],
        "n: 'web' # front\ni:\n  - \"nginx:1\" # pinned\n  - 'redis'\0n: job\ni:\n  - null\0n: \"none\" # last\ni: []\0",
        0,
    )?;
    check(
        IMAGES,
        ITEMS,
        JSON,
        "{\"n\":\"web\",\"i\":[\"nginx:1\",\"redis\"]}\n{\"n\":\"job\",\"i\":[null]}\n{\"n\":\"none\",\"i\":[]}\n",
        0,
    )?;
    check(
        ".items[] | [.name, .tags[]]",
        ITEMS,
        &[],
        "- 'web' # front\n- a\n- \"b\"\n- job\n- \"none\" # last\n",
        0,
    )?;
    check(
        ".items[] | {\"c\": [.containers[]]}",
        ITEMS,
        &[],
        "c:\n  # first\n  - name: c1\n    image: \"nginx:1\" # pinned\n    ports: [{port: 0x50}, {port: 443}]\n  - {name: c2, image: 'redis'}\nc:\n  - name: c3\n    ports: ~\nc: []\n",
        0,
    )?;
    check(
        ".items[] | [.containers[].ports[].port]",
        ITEMS,
        &[],
        "- 0x50\n- 443\n[]\n[]\n",
        0,
    )?;
    check(
        ".items[] | [.containers[] | select(.image == \"redis\") | .name]",
        ITEMS,
        &[],
        "- c2\n[]\n[]\n",
        0,
    )?;
    check(
        ".items[] | {\"l\": [.containers[] | length], \"f\": [.containers[].ports[0]]}",
        ITEMS,
        JSON,
        "{\"l\":[3,2],\"f\":[{\"port\":80},null]}\n{\"l\":[2],\"f\":[null]}\n{\"l\":[],\"f\":[]}\n",
        0,
    )
}

/// Separators, a document with no node to build from, one that fails part way (nothing of it
/// prints, #2392), a scalar where a list is read, aliases and JSON input.
#[test]
fn documents_with_arrays_of_elements_match_yq_6813() -> Result<()> {
    let names = ".u[] | {\"x\": [.t[].n]}";
    let docs = "u: [{t: [{n: 1}]}]\n---\nu: [{t: [{n: 2}, {}]}]\n";
    check(names, docs, &[], "x:\n  - 1\n---\nx:\n  - 2\n  - null\n", 0)?;
    check(
        names,
        "u: [{t: [{n: 1}]}]\n---\nu: []\n---\nu: [{t: [{n: 2}, {}]}]\n",
        &["-N"],
        "x:\n  - 1\nx: []\nx:\n  - 2\n  - null\n",
        0,
    )?;
    check(
        names,
        "u: [{t: [{n: 1}]}]\n---\nu: [{t: [{n: 1}]}, {t: [[1]]}]\n---\nu: [{t: []}]\n",
        &[],
        "x:\n  - 1\n",
        1,
    )?;
    let list = ".u[] | [.t[]]";
    check(
        list,
        "u: [{t: 5}, {t: ~}, {t: abc}, {t: {a: 1}}]\n",
        &[],
        "[]\n[]\n[]\n- 1\n",
        0,
    )?;
    check(list, "u: [{t: []}]\n", &["-e"], "[]\n", 0)?;
    check(
        list,
        "u: [{t: &x [1, 2]}, {t: *x}, {<<: {t: [3]}}]\n",
        &[],
        "- 1\n- 2\n- 1\n- 2\n- 3\n",
        0,
    )?;
    check(
        ".u[] | [.[]]",
        "{\"u\":[[1.0,\"1\",{\"1\":\"a\"}],[]]}",
        &["-p", "json", "-o", "yaml"],
        "- 1\n- \"1\"\n- \"1\": a\n[]\n",
        0,
    )
}
