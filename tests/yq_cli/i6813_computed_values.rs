//! #6813: the results of a `PATH[]` fan-out that builds arithmetic, a `//` default or a bare
//! `length` are written as they are produced too. What is printed is what it was: every expected
//! output is a live capture from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const ITEMS: &str = "items:
  - name: 'web' # front
    port: 0x50 # hex
    weight: 1.50
    tags: [a, \"b\"]
    zone: \"eu\" # z
  - name: job
    port: 443
    tags: []
  # last
  - name: \"none\"
    zone: ~
";

const SERVICES: &str =
    ".items[] | {\"id\": \"svc-\" + .name, \"next\": 1 + .port, \"zone\": .zone // \"none\"}";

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
fn computed_values_match_yq_6813() -> Result<()> {
    let plain = "id: svc-web\nnext: 81\nzone: \"eu\" # z\nid: svc-job\nnext: 444\nzone: none\nid: svc-none\nnext: 1\nzone: none\n";
    check(SERVICES, ITEMS, &[], plain, 0)?;
    check(SERVICES, ITEMS, &["-e"], plain, 0)?;
    check(
        SERVICES,
        ITEMS,
        &["-P"],
        "id: svc-web\nnext: 81\nzone: eu # z\nid: svc-job\nnext: 444\nzone: none\nid: svc-none\nnext: 1\nzone: none\n",
        0,
    )?;
    check(
        SERVICES,
        ITEMS,
        &["-0"],
        "id: svc-web\nnext: 81\nzone: \"eu\" # z\0id: svc-job\nnext: 444\nzone: none\0id: svc-none\nnext: 1\nzone: none\0",
        0,
    )?;
    check(
        SERVICES,
        ITEMS,
        JSON,
        "{\"id\":\"svc-web\",\"next\":81,\"zone\":\"eu\"}\n{\"id\":\"svc-job\",\"next\":444,\"zone\":\"none\"}\n{\"id\":\"svc-none\",\"next\":1,\"zone\":\"none\"}\n",
        0,
    )?;
    // A null `*` a number is nothing, which leaves no object.
    check(
        ".items[] | {\"n\": .name, \"t\": (.tags | length) + 1, \"k\": length, \"w\": .weight * 2}",
        ITEMS,
        &[],
        "n: 'web' # front\nt: 3\nk: 5\nw: !!float 3\n",
        0,
    )?;
    check(
        ".items[] | {\"p\": [.port - 1, 10 / 4], \"neg\": (.weight // 1) * -1}",
        ITEMS,
        JSON,
        "{\"p\":[79,2.5],\"neg\":-1.5}\n{\"p\":[442,2.5],\"neg\":-1}\n{\"p\":[2.5],\"neg\":-1}\n",
        0,
    )?;
    check(
        ".items[] | {\"t\": .tags + [\"x\"]}",
        ITEMS,
        JSON,
        "{\"t\":[\"a\",\"b\",\"x\"]}\n{\"t\":[\"x\"]}\n{\"t\":[\"x\"]}\n",
        0,
    )?;
    check(
        ".items[] | [.tags[] | . + \"!\"]",
        ITEMS,
        JSON,
        "[\"a!\",\"b!\"]\n[]\n[]\n",
        0,
    )?;
    check(
        ".items[] | {\"z\": .zone // .tags}",
        ITEMS,
        &[],
        "z: \"eu\" # z\nz: []\nz: null\n",
        0,
    )?;
    check(".items[] | [length]", ITEMS, &[], "- 5\n- 3\n- 2\n", 0)
}

/// Separators, a document with no node to build from, one that fails part way (nothing of it
/// prints, #2392), a result JSON cannot hold, aliases and JSON input.
#[test]
fn documents_with_computed_values_match_yq_6813() -> Result<()> {
    let next = ".u[] | {\"x\": 1 + .a}";
    let docs = "u: [{a: 1}]\n---\nu: []\n---\nu: [{a: 2}, {}]\n";
    check(next, docs, &[], "x: 2\n---\nx: 3\nx: 1\n", 0)?;
    check(next, docs, &["-N"], "x: 2\nx: 3\nx: 1\n", 0)?;
    check(
        next,
        "u: [{a: 1}]\n---\nu: [{a: 2}, {a: [1]}]\n---\nu: [{a: 3}]\n",
        &[],
        "x: 2\n",
        1,
    )?;
    check(next, "u: [{a: &x 1}, {a: *x}]\n", &[], "", 1)?;
    check(
        ".u[] | {\"x\": .a / .b}",
        "u: [{a: 1, b: 2}, {a: 1, b: 0}]\n",
        JSON,
        "{\"x\":0.5}\n",
        1,
    )?;
    check(
        ".u[] | {\"x\": .a + .b}",
        "u: [{a: 1}, {}, {a: x, b: 'y'}]\n",
        &[],
        "x: 1\nx: xy\n",
        0,
    )?;
    check(
        ".u[] | select(.a == 9) | [.a + 1]",
        "u: [{a: 1}]\n",
        &[],
        "[]\n",
        0,
    )?;
    check(
        ".u[] | {\"n\": .n, \"1\": .a // \"0x1\"}",
        "u: [{n: \"a\", a: 0x1f}, {n: b}]\n",
        &[],
        "n: \"a\"\n\"1\": 0x1f\nn: b\n\"1\": \"0x1\"\n",
        0,
    )?;
    check(
        ".u[] | {\"1\": .a + 1}",
        "{\"u\":[{\"a\":1.0},{\"a\":2.5}]}",
        &["-p", "json", "-o", "yaml"],
        "\"1\": 2\n\"1\": 3.5\n",
        0,
    )
}
