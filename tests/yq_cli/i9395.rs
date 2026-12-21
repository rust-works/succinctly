//! #9395: yq reads the right side of `=` and `op=` again for every target, so it sees what the
//! targets before it wrote. `succinctly yq` read it once. Every expected output was captured from
//! yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "m: {a: {n: 1, p: 2}, b: {n: 3, p: 4}}\nl: [1, 2, 3]\ncfg: {r: 7}\n";

/// The right side reads a node an earlier target changed.
#[rustfmt::skip]
const CHANGED: &[(&str, &str)] = &[
    (".m[].n = .m.a.n + 10", "{\"m\":{\"a\":{\"n\":11,\"p\":2},\"b\":{\"n\":21,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".m[].n += .m.a.n", "{\"m\":{\"a\":{\"n\":2,\"p\":2},\"b\":{\"n\":5,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".l[] *= .l[0] + 1", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[2,6,9],\"cfg\":{\"r\":7}}\n"),
    (".l[] = .l[0] + 1", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[2,3,3],\"cfg\":{\"r\":7}}\n"),
    (".l[] = ([.l[]] | join(\"-\"))", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[\"1-2-3\",\"1-2-3-2-3\",\"1-2-3-1-2-3-2-3-3\"],\"cfg\":{\"r\":7}}\n"),
    (".l[0:2][] = .l[0] + 1", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".cfg.r as $v | .l[] = .l[0] + $v", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[8,15,15],\"cfg\":{\"r\":7}}\n"),
    ("(.l[], .cfg.r) = .l[1] + 1", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[3,3,4],\"cfg\":{\"r\":4}}\n"),
    ("(.m.a.n, .m.a.n) += .m.a.n", "{\"m\":{\"a\":{\"n\":4,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    ("(.l[-1], .l[0]) = .l[2] + 1", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[5,2,4],\"cfg\":{\"r\":7}}\n"),
    (".m[][(\"n\", \"p\")] = .m.b.n + 10", "{\"m\":{\"a\":{\"n\":13,\"p\":13},\"b\":{\"n\":13,\"p\":23}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
];

/// The right side yields nothing once an earlier target changed what it selects: no more is written.
#[rustfmt::skip]
const EMPTY: &[(&str, &str)] = &[
    (".m[].n -= (.m.a.n | select(. == 1))", "{\"m\":{\"a\":{\"n\":0,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".m[].n = (.m.a.n | select(. == 1) | . + 4)", "{\"m\":{\"a\":{\"n\":5,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    ("(.l[0], .l[1], .l[2]) = (.l[1] | select(. == 2) | . + 1)", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[3,3,3],\"cfg\":{\"r\":7}}\n"),
    (".m[].new = (.m.a.new | select(. == null) | 5)", "{\"m\":{\"a\":{\"n\":1,\"p\":2,\"new\":5},\"b\":{\"n\":3,\"p\":4,\"new\":5}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
];

/// The right side reads nothing a target changes, or reads only a container's length.
#[rustfmt::skip]
const SAME: &[(&str, &str)] = &[
    (".m[].n = .cfg.r", "{\"m\":{\"a\":{\"n\":7,\"p\":2},\"b\":{\"n\":7,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".m[].n |= . + 1", "{\"m\":{\"a\":{\"n\":2,\"p\":2},\"b\":{\"n\":4,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".l[] = (.l | length)", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[3,3,3],\"cfg\":{\"r\":7}}\n"),
    (".l[] = .l[2]", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[3,3,3],\"cfg\":{\"r\":7}}\n"),
    (".m[].t = .m.a.n", "{\"m\":{\"a\":{\"n\":1,\"p\":2,\"t\":1},\"b\":{\"n\":3,\"p\":4,\"t\":1}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".m[].n *= .m.b.n", "{\"m\":{\"a\":{\"n\":3,\"p\":2},\"b\":{\"n\":9,\"p\":4}},\"l\":[1,2,3],\"cfg\":{\"r\":7}}\n"),
    (".l[] = 5", "{\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4}},\"l\":[5,5,5],\"cfg\":{\"r\":7}}\n"),
];

/// `m.a` and `m.c` are aliases of `b`.
const ALIASED: &str = "b: &b {n: 1, p: 2}\nm: {a: *b, b: {n: 3, p: 4}, c: *b}\nl: [1, 2, 3]\n";

#[rustfmt::skip]
const ALIASED_ROWS: &[(&str, &str)] = &[
    (".m[].n = .m.a.n + 10", "{\"b\":{\"n\":21,\"p\":2},\"m\":{\"a\":{\"n\":21,\"p\":2},\"b\":{\"n\":21,\"p\":4},\"c\":{\"n\":21,\"p\":2}},\"l\":[1,2,3]}\n"),
    (".m[].n += .b.n", "{\"b\":{\"n\":4,\"p\":2},\"m\":{\"a\":{\"n\":4,\"p\":2},\"b\":{\"n\":5,\"p\":4},\"c\":{\"n\":4,\"p\":2}},\"l\":[1,2,3]}\n"),
    (".m[][(\"n\", \"p\")] = .b.n + 10", "{\"b\":{\"n\":21,\"p\":31},\"m\":{\"a\":{\"n\":21,\"p\":31},\"b\":{\"n\":21,\"p\":21},\"c\":{\"n\":21,\"p\":31}},\"l\":[1,2,3]}\n"),
    ("(.b.n, .m.b.n) = .m.c.n + 1", "{\"b\":{\"n\":2,\"p\":2},\"m\":{\"a\":{\"n\":2,\"p\":2},\"b\":{\"n\":3,\"p\":4},\"c\":{\"n\":2,\"p\":2}},\"l\":[1,2,3]}\n"),
    (".l[] = .m.a.n + .l[0]", "{\"b\":{\"n\":1,\"p\":2},\"m\":{\"a\":{\"n\":1,\"p\":2},\"b\":{\"n\":3,\"p\":4},\"c\":{\"n\":1,\"p\":2}},\"l\":[2,3,3]}\n"),
];

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
fn a_later_target_sees_what_an_earlier_one_wrote_9395() -> Result<()> {
    check(DOC, CHANGED)
}

#[test]
fn a_right_side_that_becomes_empty_writes_no_more_9395() -> Result<()> {
    check(DOC, EMPTY)
}

#[test]
fn a_right_side_no_target_changes_is_the_same_for_all_9395() -> Result<()> {
    check(DOC, SAME)
}

#[test]
fn an_alias_shows_the_write_to_its_anchor_9395() -> Result<()> {
    check(ALIASED, ALIASED_ROWS)
}

/// Over two files `--eval-all` reads the right side from the list of both, which one document
/// cannot be asked for again: `[.l[]] | length` is 6 for every target, not 3 after the first.
#[test]
fn a_right_side_read_over_several_documents_is_kept_9395() -> Result<()> {
    let dir = tempfile::TempDir::new()?;
    let files = [
        ("a.yaml", "l: [1, 2, 3]\n"),
        ("b.yaml", "l: [10, 20, 30]\n"),
    ];
    let mut paths = Vec::new();
    for (name, text) in files {
        let path = dir.path().join(name);
        std::fs::write(&path, text)?;
        paths.push(path);
    }
    let refs: Vec<&std::path::Path> = paths.iter().map(std::path::PathBuf::as_path).collect();
    for (filter, expected) in [
        (
            ".l[] = ([.l[]] | length)",
            "{\"l\":[6,6,6]}\n{\"l\":[6,6,6]}\n",
        ),
        (".l[] = .l[1]", "{\"l\":[20,20,20]}\n{\"l\":[20,20,20]}\n"),
    ] {
        let (stdout, stderr, code) =
            crate::run_yq_files(filter, &refs, &["ea", "-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}: {stderr}");
    }
    let (stdout, _, code) =
        crate::run_yq_files(".l[] = .l[0] + 1", &refs[..1], &["ea", "-o=json", "-I=0"])?;
    assert_eq!((stdout.as_str(), code), ("{\"l\":[2,3,3]}\n", 0));
    Ok(())
}

/// A target under one written before it, the document itself included: yq found it before the
/// write replaced what it stood in, so nothing it writes reaches the document (#8142).
#[rustfmt::skip]
const NESTED: &[(&str, &str, &str)] = &[
    ("(.m, ., .m) = (. + {})", "m: null\n", "{\"m\":{\"m\":null}}\n"),
    ("(., .m) = (. + {})", "m: null\n", "{\"m\":null}\n"),
    ("(.m, .m) = {\"m\": .m}", "m: 1\n", "{\"m\":{\"m\":{\"m\":1}}}\n"),
    ("(.m.x, .m, .m.x) = {\"x\": .m}", "m: {x: 1}\n", "{\"m\":{\"x\":{\"x\":{\"x\":{\"x\":1}}}}}\n"),
    ("(.m, .m.x, .n) = {\"x\": .m}", "m: {x: 1}\nn: 2\n", "{\"m\":{\"x\":{\"x\":1}},\"n\":{\"x\":{\"x\":{\"x\":1}}}}\n"),
    ("(.., .m) = (. + {})", "m: {x: 1}\n", "{\"m\":{\"x\":1}}\n"),
    ("(.m, ., .m) += {\"k\": .m}", "m: {x: 1}\n", "{\"m\":{\"x\":1,\"k\":{\"x\":1}},\"k\":{\"x\":1,\"k\":{\"x\":1}}}\n"),
    ("(.n, .m, .m.x) += {\"x\": .n}", "m: {x: null, y: 1}\nn: ~\n", "{\"m\":{\"x\":{\"x\":null},\"y\":1},\"n\":{\"x\":null}}\n"),
];

#[test]
fn a_target_under_one_written_before_it_writes_nothing_9395() -> Result<()> {
    for (filter, doc, expected) in NESTED {
        check(doc, &[(filter, expected)])?;
    }
    // The outer write leaves `.d` as it was; the inner one still raises, on the node it found.
    let (_, stderr, code) =
        run_yq_stdin_with_stderr("(.d, .d.b) += {\"c\": .d.c}", "d: {b: 1, c: 2}\n", &[])?;
    assert_eq!(code, 1, "{stderr}");
    Ok(())
}

/// With an alias anywhere in the document, a target under one written before it is still
/// written: yq gives `{"m":{"m":{"a":1},"x":1,"y":1},"x":1,"y":1}` (#9510).
#[test]
fn a_target_under_one_written_before_it_is_still_written_with_an_alias_until_9510() -> Result<()> {
    check(
        "m: {a: 1}\nx: &x 1\ny: *x\n",
        &[(
            "(.m, ., .m) = (. + {})",
            "{\"m\":{\"m\":{\"m\":{\"a\":1},\"x\":1,\"y\":1},\"x\":1,\"y\":1},\"x\":1,\"y\":1}\n",
        )],
    )
}

/// What the right side reads is found where it is only counted, through an alias or a merge, and
/// below a target the write creates first.
#[rustfmt::skip]
const FOUND: &[(&str, &str)] = &[
    ("(.l, .z) = ([.l[] | \"q\"] | length)", "{\"l\":3,\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":1}\n"),
    ("(.l, .z) = (.l | map(1))", "{\"l\":[1,1,1],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":[1,1,1]}\n"),
    ("(.y.n, .z) = .x.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":3}\n"),
    ("(.x.n, .z) = .y.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":3}\n"),
    ("(.m.n, .z) = .x.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":3}\n"),
    ("(.x.n, .z) = .m.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":3}\n"),
    ("(.y.n, .z) += .x.n", "{\"l\":[1,2,3],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":2}\n"),
    ("(.l[5], .z) = (.l | length)", "{\"l\":[1,2,3,null,null,6],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":6}\n"),
    (".l[5] = (.l | length)", "{\"l\":[1,2,3,null,null,6],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":0}\n"),
    ("(.z, .l[5]) = (.l | length)", "{\"l\":[1,2,3,null,null,6],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":6}\n"),
    ("(.q.r, .z) = (.q | length)", "{\"l\":[1,2,3],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":1,\"q\":{\"r\":1}}\n"),
    ("(.l[5], .z) += (.l | length)", "{\"l\":[1,2,3,null,null,6],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":6}\n"),
    ("(.y, .z) = .x.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":1},\"y\":2,\"m\":{\"n\":1,\"k\":2},\"z\":2}\n"),
    ("(.y[\"n\"], .z) = [.x.n, .y.n]", "{\"l\":[1,2,3],\"x\":{\"n\":[1,1]},\"y\":{\"n\":[1,1]},\"m\":{\"n\":[1,1],\"k\":2},\"z\":[[1,1],[1,1]]}\n"),
    ("(.y.n, .l[]) = .x.n + 1", "{\"l\":[3,3,3],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":0}\n"),
    ("(.l[], .y.n, .z) += .x.n", "{\"l\":[2,3,4],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":2}\n"),
    ("(.l[0], .z) = .x.n + 1", "{\"l\":[2,2,3],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":2}\n"),
    ("(.m.n, .y.n, .z) = .x.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":3},\"y\":{\"n\":3},\"m\":{\"n\":3,\"k\":2},\"z\":4}\n"),
    ("(.m.k, .z) = .x.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":1},\"y\":{\"n\":1},\"m\":{\"n\":1,\"k\":2},\"z\":2}\n"),
    ("(.z, .y.n) = .x.n + 1", "{\"l\":[1,2,3],\"x\":{\"n\":2},\"y\":{\"n\":2},\"m\":{\"n\":2,\"k\":2},\"z\":2}\n"),
];

#[test]
fn what_the_right_side_reads_is_found_9395() -> Result<()> {
    check(
        "l: [1, 2, 3]\nx: &x {n: 1}\ny: *x\nm: {<<: *x, k: 2}\nz: 0\n",
        FOUND,
    )
}
