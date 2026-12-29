//! #6813: the results of a `PATH[]` fan-out whose reads index a sequence (`.containers[0].image`)
//! are written as they are produced too. What is printed is what it was: every expected output is a
//! live capture from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const PODS: &str = "items:
  - metadata: {name: web}
    spec:
      containers:
        - name: 'c1' # main
          image: \"nginx:1\" # pin
          ports: [80, 0x1bb]
        - {name: side, image: envoy}
  - metadata:
      name: db
    spec:
      containers:
        - image: pg
          ports: [5432]
";

const IMAGES: &str = ".items[] | {\"n\": .metadata.name, \"i\": .spec.containers[0].image, \
                      \"p\": .spec.containers[0].ports[-1]}";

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
fn constructions_of_indexed_reads_match_yq_6813() -> Result<()> {
    check(
        IMAGES,
        PODS,
        &[],
        "n: web\ni: \"nginx:1\" # pin\np: 0x1bb\nn: db\ni: pg\np: 5432\n",
        0,
    )?;
    check(
        IMAGES,
        PODS,
        &["-P"],
        "n: web\ni: nginx:1 # pin\np: 0x1bb\nn: db\ni: pg\np: 5432\n",
        0,
    )?;
    check(
        IMAGES,
        PODS,
        JSON,
        "{\"n\":\"web\",\"i\":\"nginx:1\",\"p\":443}\n{\"n\":\"db\",\"i\":\"pg\",\"p\":5432}\n",
        0,
    )?;
    check(
        ".items[] | [.metadata.name, .spec.containers[0]]",
        PODS,
        &[],
        "- web\n- name: 'c1' # main\n  image: \"nginx:1\" # pin\n  ports: [80, 0x1bb]\n\
         - db\n- image: pg\n  ports: [5432]\n",
        0,
    )
}

#[test]
fn indexed_steps_and_predicates_match_yq_6813() -> Result<()> {
    check(
        ".items[] | select(.spec.containers[0].image == \"pg\") | {\"n\": .metadata.name}",
        PODS,
        &[],
        "n: db\n",
        0,
    )?;
    check(
        ".items[] | .spec.containers[0] | {\"p\": .ports}",
        PODS,
        &[],
        "p: [80, 0x1bb]\np: [5432]\n",
        0,
    )?;
    check(
        ".items[].spec.containers[0].ports[] | [.]",
        PODS,
        JSON,
        "[80]\n[443]\n[5432]\n",
        0,
    )?;
    check(
        ".[0].u[] | {\"x\": .a[1]}",
        "- u: [{a: [1, 2]}, {a: [3]}, {}]\n- 5\n",
        &[],
        "x: 2\nx: null\nx: null\n",
        0,
    )?;
    check(
        ".u[] | {\"x\": .a[0]}",
        "u: [{a: {0: z}}, {a: {b: 1}}]\n",
        JSON,
        "{\"x\":\"z\"}\n{\"x\":null}\n",
        0,
    )
}

/// Separators, `-e`, a document that fails part way (nothing of it prints, #2392) and an alias.
#[test]
fn documents_of_indexed_reads_match_yq_6813() -> Result<()> {
    check(
        ".u[] | {\"x\": .a[0]}",
        "u: [{a: [\"no\"]}, {a: [~]}]\n---\nu: []\n---\nu: [{a: [True]}]\n",
        &["-e"],
        "x: \"no\"\nx: ~\n---\nx: True\n",
        0,
    )?;
    check(
        ".u[] | {\"x\": .a[-2]}",
        "u: [{a: [1, 2]}]\n---\nu: [{a: [1, 2]}, {a: [1]}]\n---\nu: [{a: [5, 6]}]\n",
        &[],
        "x: 1\n",
        1,
    )?;
    check(
        ".u[] | {\"x\": .a[0]}",
        "u: [{a: [&k {q: 1}]}, {a: [*k]}]\n",
        JSON,
        "{\"x\":{\"q\":1}}\n{\"x\":{\"q\":1}}\n",
        0,
    )?;
    let json = "{\"u\":[{\"a\":[1.0,2]},{\"a\":[\"1\"]}]}";
    check(
        ".u[] | [.a[0]]",
        json,
        &["-p", "json", "-o", "yaml"],
        "- 1\n- \"1\"\n",
        0,
    )?;
    check(
        ".u[] | [.a[0], .a[1]]",
        json,
        &["-p", "json", "-o", "json", "-I0"],
        "[1,2]\n[\"1\",null]\n",
        0,
    )
}
