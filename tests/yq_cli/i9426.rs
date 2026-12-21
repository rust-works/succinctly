//! #9426: a computed index key that a stage emits after one that matched nothing
//! (`.a[(.zz | "k")]`) is that key for a write too. The write took it for no key at all, which is
//! every child of the target, and changed them all.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: {k: p, l: {p: 1, q: 2}, zn: ~}\nl: [1, 2, 3]\ns: t\n";
const TWO: &str = "a: {k: 1, l: 2}\nb: {k: 3, l: 4}\n";

/// The run (`two` and `ea` read `TWO`, `ea` under `--eval-all`), the filter, yq's output. The rows
/// whose key gives nothing at all (`.a[.zz]`) reach every child in both. Several keys of several
/// containers are read container by container (#9358).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("", ".a[(.zz | \"k\")] = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | \"k\")] |= 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | \"k\")] += \"x\"", "{\"a\":{\"k\":\"px\",\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | \"new\")] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null,\"new\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".l[(.zz | 1)] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,9,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | [1] | length)] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null,\"0\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | \"k*\")] = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | \"k\" | . + \"x\")] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null,\"kx\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | true)] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null,\"true\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | null)] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null,\"null\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | \"\\(1)\")] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null,\"1\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | {\"x\": \"k\"} | .x)] = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | \"k\")][\"y\"] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".zz[(.yy | \"k\")] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\",\"zz\":{\"k\":9}}\n"),
    ("", ".a.l[(.zz | \"p\")] |= . + 1", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":2,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", "(.a[(.zz | \"k\")], .s) = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":9}\n"),
    ("", ".l |= map(. + 1) | .l[(.zz | 0)] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[9,3,4],\"s\":\"t\"}\n"),
    ("", "pick([\"a\"]) | .a[(.zz | \"k\")] = 1", "{\"a\":{\"k\":1,\"l\":{\"p\":1,\"q\":2},\"zn\":null}}\n"),
    ("", ".a[(.zz | \"k\" | upcase)] = 9", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null,\"K\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz[] | \"k\")] = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.l[] | select(. > 5) | \"k\")] = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(select(false) | \"k\")] = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", "with(.a[(.zz | \"k\")]; . = 9)", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", "del(.a[(.zz | \"k\")])", "{\"a\":{\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | (., \"k\"))] = 9", "{\"a\":{\"k\":9,\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", "[.a[(.zz | \"k\")] | path]", "[[\"a\",\"k\"]]\n"),
    ("", ".a | to_entries | .[] | select(.key == \"k\") | .[(.zz | \"value\")]", "\"p\"\n"),
    ("", ".a[.zz] = 9", "{\"a\":{\"k\":9,\"l\":9,\"zn\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | select(true))] = 9", "{\"a\":{\"k\":9,\"l\":9,\"zn\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", ".a[(.zz | upcase)] = 9", "{\"a\":{\"k\":9,\"l\":9,\"zn\":9},\"l\":[1,2,3],\"s\":\"t\"}\n"),
    ("", "del(.l[.zz])", "{\"a\":{\"k\":\"p\",\"l\":{\"p\":1,\"q\":2},\"zn\":null},\"l\":[],\"s\":\"t\"}\n"),
    ("ea", ".[] | .[(.zz | \"k\")] | path", "[\"a\",\"k\"]\n[\"b\",\"k\"]\n"),
    ("ea", ".a[(.zz | \"k\")] = 9", "{\"a\":{\"k\":9,\"l\":2},\"b\":{\"k\":3,\"l\":4}}\n"),
    ("two", ".[] | .[(.zz | \"l\")] |= 9", "{\"k\":1,\"l\":9}\n{\"k\":3,\"l\":9}\n"),
    ("two", ".[] | .[(.zz | \"l\")] += 9", "{\"k\":1,\"l\":11}\n{\"k\":3,\"l\":13}\n"),
    ("two", ".[] | .[(.zz | \"l\")] = 9", "{\"k\":1,\"l\":9}\n{\"k\":3,\"l\":9}\n"),
    ("two", ".a | to_entries | map(.[(.zz | \"value\")])", "[1,2]\n"),
    ("two", ".a | to_entries | .[] | .[(.zz | \"value\")]", "1\n2\n"),
    ("ea", ".[] | .[(.zz | \"k\")] | key", "\"k\"\n\"k\"\n"),
    ("ea", ".[] | .[(.zz | \"k\")] |= 9", "{\"k\":9,\"l\":2}\n{\"k\":9,\"l\":4}\n"),
    ("ea", "del(.[] | .[(.zz | \"k\")])", "{\"a\":{\"l\":2},\"b\":{\"l\":4}}\n"),
    ("two", ".[] | .[.zz] |= 9", "{\"k\":9,\"l\":9}\n{\"k\":9,\"l\":9}\n"),
    ("two", ".[][(.zz | \"k\"), \"l\"]", "1\n2\n3\n4\n"),
    ("two", ".[][(.zz | (\"k\", \"l\"))]", "1\n2\n3\n4\n"),
    ("two", ".[][(\"l\", (.zz | \"k\"))]", "2\n1\n4\n3\n"),
    ("two", "[.[][(.zz | \"k\"), \"l\"] | path]", "[[\"a\",\"k\"],[\"a\",\"l\"],[\"b\",\"k\"],[\"b\",\"l\"]]\n"),
    ("two", ".[][(.zz | (\"k\", \"l\"))] += 1", "{\"a\":{\"k\":2,\"l\":3},\"b\":{\"k\":4,\"l\":5}}\n"),
    ("two", ".[][(.zz, .yy)]", "1\n2\n3\n4\n"),
    ("ea", ".[][(.zz | \"k\"), \"l\"]", "1\n2\n3\n4\n"),
    ("ea", ".[][(.zz | (\"k\", \"l\"))]", "1\n2\n3\n4\n"),
    ("ea", ".[][(\"l\", (.zz | \"k\"))]", "2\n1\n4\n3\n"),
    ("ea", "[.[][(.zz | \"k\"), \"l\"] | path]", "[[\"a\",\"k\"],[\"a\",\"l\"],[\"b\",\"k\"],[\"b\",\"l\"]]\n"),
    ("ea", ".[][(.zz | (\"k\", \"l\"))] += 1", "{\"a\":{\"k\":2,\"l\":3},\"b\":{\"k\":4,\"l\":5}}\n"),
    ("ea", ".[][(.zz, .yy)]", "1\n2\n3\n4\n"),
    // A computed index into a node the write creates.
    ("ea", ".zz[(.zz | length)] = 1", "{\"a\":{\"k\":1,\"l\":2},\"b\":{\"k\":3,\"l\":4},\"zz\":[null,1]}\n"),
    ("ea", ".zz[(.zz | \"k\")] = 1", "{\"a\":{\"k\":1,\"l\":2},\"b\":{\"k\":3,\"l\":4},\"zz\":{\"k\":1}}\n"),
    ("ea", ".[].zz[(.zz | length)] = 1", "{\"a\":{\"k\":1,\"l\":2,\"zz\":[null,1]},\"b\":{\"k\":3,\"l\":4,\"zz\":[null,1]}}\n"),
];

#[test]
fn a_write_reaches_the_key_a_later_stage_emits_9426() -> Result<()> {
    let mut wrong = Vec::new();
    for (command, filter, expected) in ROWS {
        let mut flags = vec!["-o=json", "-I=0"];
        if *command == "ea" {
            flags.push("--eval-all");
        }
        let doc = if command.is_empty() { DOC } else { TWO };
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{command} {filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn an_error_a_later_stage_raises_is_raised_9426() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".a[(.zz | error(\"no\"))] = 9", DOC, &["-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("", 1), "{stderr}");
    assert!(stderr.contains("Error: no"), "{stderr}");
    Ok(())
}

/// Under `--eval-all` an error in a computed key ends the run, `?` or not, as in yq.
#[test]
fn an_error_in_a_computed_key_under_eval_all_is_raised_9426() -> Result<()> {
    for filter in [
        ".[][(.zz | error(\"x\"))]",
        ".[][(.zz | (\"k\", error(\"x\")))]",
        ".[] | .[(.zz | error(\"x\"))]?",
    ] {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, TWO, &["--eval-all", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "Error: x\n", 1),
            "{filter}"
        );
    }
    Ok(())
}
