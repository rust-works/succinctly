//! #8174: `with_entries` takes an alias node as it is in yq, and an alias has no keys: yq raises
//! `has no keys` whatever the anchor holds, and `-i` leaves the file alone. `succinctly yq` read
//! the anchored value, so it printed the entries and `-i` wrote them over the file.
//!
//! It raises only in a program of navigation and pass-through stages (paths, `.[]`, pipes, commas,
//! parentheses, literals, variables, arrays) around `with_entries`. Anything else can leave yq a
//! node that is no alias, or read the alias node's own empty content, while the cursor here reads
//! the anchor's: a write (`explode` is one), an encoder (`tojson` explodes what it encodes),
//! `parent`, a predicate or comparison (`select(has("p"))`, a `null` alias that yq takes for
//! truthy), `eval`. Such a program keeps the old answer, as `limitations.md` records.
//!
//! Every refused row was captured from yq v4.53.3, which writes `Error:  has no keys` (two
//! spaces: the tag it names is empty) and exits 1.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin, run_yq_stdin_with_stderr};

const MAP: &str = "a: &x {p: 1, q: {r: 2}}\ny: *x\nl: [*x, {q: 2}]\n";
const SEQ: &str = "a: &x [3, 1, 2]\ny: *x\n";
const STR: &str = "a: &x hello\ny: *x\n";
const NULL: &str = "a: &x null\ny: *x\n";
const EMPTY: &str = "a: &x {}\ny: *x\n";
const NESTED: &str = "b: &w {p: &x {p: 1}, z: *x}\ny: *w\n";
const MERGE: &str = "a: &x {p: 1}\ny: {<<: *x, r: 3}\nl: [{<<: *x}, *x]\n";
const KEY: &str = "k: &x a\ny: {*x : 1}\n";
const ROOTSEQ: &str = "- &x {p: 1}\n- *x\n";
const ALIAS_OF_EMPTY: &str = "n: &n\nm: *n\n";

/// `(document, filter)`: refused by yq and here.
const REFUSED: &[(&str, &str)] = &[
    // The issue's row.
    (MAP, ".y | with_entries(.value = 2)"),
    (MAP, ".y | with_entries(.)"),
    (SEQ, ".y | with_entries(.)"),
    (STR, ".y | with_entries(.)"),
    (NULL, ".y | with_entries(.)"),
    (EMPTY, ".y | with_entries(.)"),
    (NESTED, ".y | with_entries(.)"),
    (NESTED, ".b.z | with_entries(.)"),
    (MERGE, ".l[1] | with_entries(.)"),
    (ROOTSEQ, ".[1] | with_entries(.)"),
    (ROOTSEQ, ".[] | with_entries(.)"),
    (MAP, "(.y) | with_entries(.)"),
    (MAP, "(.y | .) | with_entries(.)"),
    (MAP, ".y | . | with_entries(.)"),
    (MAP, ".l[0] | with_entries(.)"),
    (MAP, ".l[] | with_entries(.)"),
    (MAP, "(.a, .y) | with_entries(.)"),
    (MAP, "(.y, .a) | with_entries(.)"),
    (MAP, ".a, (.y | with_entries(.))"),
    (MAP, ".y as $v | $v | with_entries(.)"),
    (MAP, ". as $r | $r.y | with_entries(.)"),
    (MAP, "[.y] | .[0] | with_entries(.)"),
    (MAP, "[.y | with_entries(.)]"),
    (MAP, ".y | with_entries(.) | .p"),
    (MAP, ".y | with_entries(.) | with_entries(.)"),
    (MAP, "[.y][] | with_entries(.)"),
    (MAP, "(.y, 1) | with_entries(.)"),
    // The body is never run: it neither answers nor raises.
    (MAP, ".y | with_entries(select(false))"),
    (MAP, ".y | with_entries(error(\"boom\"))"),
    // A body that reads each entry's position takes the same node.
    (MAP, ".y | with_entries(.value = key)"),
    (MAP, ".y | with_entries(.value = path)"),
    // A body that writes the entries.
    (MAP, ".y | with_entries(.key |= \"k_\" + .)"),
    (MAP, ".y | with_entries(.value |= type)"),
    (MAP, ".l[] | with_entries(.value = 2)"),
    // Direct writes and post-write reads (#8519).
    (MAP, ".y |= with_entries(.)"),
    (MAP, ".z = (.y | with_entries(.))"),
    (MAP, "with(.y; with_entries(.))"),
    (MAP, ".a.p = 9 | .y | with_entries(.)"),
];

#[test]
fn with_entries_over_an_alias_has_no_keys_8174() -> Result<()> {
    for &(doc, filter) in REFUSED {
        for flags in [&[][..], &["-o=json", "-I=0"][..]] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
            // yq streams what came before the alias; the rows here have an alias first or hold
            // their results back, except the ones that read `.a` first.
            if !filter.starts_with(".a, ") && !filter.starts_with("(.a, ") {
                assert_eq!(stdout, "", "{doc:?} {filter}");
            }
            assert_eq!(
                (stderr.trim_end(), code),
                ("Error:  has no keys", 1),
                "{doc:?} {filter}"
            );
        }
    }
    Ok(())
}

#[test]
fn in_place_leaves_the_file_as_it_was_8174() -> Result<()> {
    for (doc, filter) in [
        (MAP, ".y | with_entries(.value = 2)"),
        (MAP, ".l[0] | with_entries(.)"),
        (SEQ, ".y | with_entries(.)"),
        (
            "a: &x {p: 1}\ny: *x\n---\ny: {p: 2}\n",
            ".y | with_entries(.)",
        ),
        (
            "y: {p: 2}\n---\na: &x {p: 1}\ny: *x\n",
            ".y | with_entries(.)",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        file.write_all(doc.as_bytes())?;
        let path = file.path().to_str().expect("utf-8 path");
        let (stdout, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{doc:?} {filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, doc, "{filter}");
    }
    Ok(())
}

#[test]
fn a_document_before_the_alias_is_still_printed_8174() -> Result<()> {
    let doc = "y: {p: 2}\n---\na: &x {p: 1}\ny: *x\n";
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(".y | with_entries(.)", doc, &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.trim_end(), code),
        ("p: 2\n", "Error:  has no keys", 1)
    );
    Ok(())
}

/// `(document, filter, stdout)`: nodes that are not aliases, as yq answers them.
const ANSWERED: &[(&str, &str, &str)] = &[
    (MAP, ".a | with_entries(.)", "{\"p\":1,\"q\":{\"r\":2}}\n"),
    (MAP, ".y.q | with_entries(.)", "{\"r\":2}\n"),
    (MAP, ".y | .q | with_entries(.value = 3)", "{\"r\":3}\n"),
    (
        MAP,
        ".y[] | select(tag == \"!!map\") | with_entries(.)",
        "{\"r\":2}\n",
    ),
    (
        MAP,
        ".a as $v | $v | with_entries(.)",
        "{\"p\":1,\"q\":{\"r\":2}}\n",
    ),
    (NULL, ".a | with_entries(.)", ""),
    (KEY, ".y | with_entries(.)", "{\"a\":1}\n"),
    (
        MERGE,
        ".y | with_entries(select(.key == \"r\"))",
        "{\"r\":3}\n",
    ),
    (
        MAP,
        "explode(.) | .y | with_entries(.)",
        "{\"p\":1,\"q\":{\"r\":2}}\n",
    ),
];

#[test]
fn a_node_that_is_no_alias_keeps_its_entries_8174() -> Result<()> {
    for &(doc, filter, want) in ANSWERED {
        assert_eq!(
            run_yq_stdin(filter, doc, &["-o=json", "-I=0"])?,
            (want.to_string(), 0),
            "{doc:?} {filter}"
        );
    }
    Ok(())
}

/// yq answers each of these: it has changed the node, or named the anchor's, by the time
/// `with_entries` reads it, or a predicate before it selected nothing. Raising would be new here, so
/// each keeps an answer, as on main. The output is not pinned: where a write sits in a binding it
/// still reads the input, as before.
const YQ_ANSWERS: &[(&str, &str)] = &[
    (MAP, "explode(.) as $e | .y | with_entries(.)"),
    (MAP, ".y | explode(.) as $e | with_entries(.)"),
    (MAP, "(explode(.) | .a), (.y | with_entries(.))"),
    (MAP, "(.y = {\"n\": 1}) as $x | .y | with_entries(.)"),
    (MAP, "(.y = .a.q) as $x | .y | with_entries(.)"),
    (MAP, "eval(\"explode(.)\") as $e | .y | with_entries(.)"),
    (MAP, "(.y.p | parent) | with_entries(.)"),
    (MAP, "(.y.p | parent) as $m | $m | with_entries(.)"),
    (MAP, ".y.p | parent | with_entries(.)"),
    (MAP, ".y.q.r | parent(2) as $m | $m | with_entries(.)"),
    // An encoder explodes the alias it encodes, in place.
    (MAP, "(.y | tojson) as $j | .y | with_entries(.)"),
    (MAP, "(.y | @json) as $j | .y | with_entries(.)"),
    (MAP, "(. | to_props) as $j | .y | with_entries(.)"),
    (MAP, ".y | select(tojson != \"\") | with_entries(.)"),
    // A `null` alias is truthy and not `null` to yq, so these select nothing.
    (ALIAS_OF_EMPTY, ".m | select(not) | with_entries(.)"),
    (ALIAS_OF_EMPTY, ".m | select(. == null) | with_entries(.)"),
    // A predicate reads the alias node's own empty content.
    (MAP, ".y | select(has(\"p\")) | with_entries(.value = 2)"),
    (MAP, ".y | select(length > 0) | with_entries(.)"),
];

const D1: &str = "a: &x {p: 1}\ny: *x\n";
const D2: &str = "s: &s [1, 2]\nt: *s\n";
const D6: &str = "top: {a: &x {p: 1}, y: *x}\nlist: [*x, {m: *x}]\n";
const D9: &str = "a: &x\n  p: &q {k: 1}\ny: *x\nw: *q\n";

/// An encoder in one `with_entries` body explodes the alias a variable names, in place, so a later
/// `$v | with_entries(.)` reads a mapping in yq. `(document, filter, flags)`.
const ENCODED_IN_A_BODY: &[(&str, &str, &[&str])] = &[
    (D1, ".y as $v | (.a | with_entries(select(($v | tojson) != \"\"))) as $e | $v | with_entries(.)", &[]),
    (D1, ".y as $v | (.a | with_entries(select(($v | @json) != \"\"))) as $e | $v | with_entries(.)", &[]),
    (D1, ".y as $v | (.a | with_entries(select(($v | to_props) != \"\"))) as $e | $v | with_entries(.)", &[]),
    (D1, ".y as $v | (.a | with_entries(select(($v | to_xml) != \"\"))) as $e | $v | with_entries(.)", &[]),
    (D1, ".y as $v | (.a | with_entries(select(($v | tojson) != \"\"))) as $e | $v | with_entries(.)", &["-o=json"]),
    (D1, ".y as $v | (.a | with_entries(select(($v | tojson) != \"\"))) as $e | [$v] | .[0] | with_entries(.)", &[]),
    (D1, ".y as $v | (.a | with_entries(select(($v | tojson) != \"\"))) as $e | $v | with_entries(.value = 2)", &[]),
    (D1, ".y as $v | [.a | with_entries(select(($v | tojson) != \"\"))] | $v | with_entries(.)", &[]),
    (D1, ".y as $v | .a | with_entries(select(($v|tojson) != \"\")) | $v | with_entries(.)", &[]),
    (D1, ".y as $v | (.a | with_entries(select(($v|tojson) != \"\"))), ($v | with_entries(.))", &[]),
    (D2, ".t as $v | (.s | with_entries(select(($v | tojson) != \"\"))) as $e | $v | with_entries(.)", &[]),
    (D9, ".w as $v | (.a | with_entries(select(($v | tojson) != \"\"))) as $e | $v | with_entries(.)", &[]),
    (D6, ".list[0] as $v | (.top | with_entries(select(($v | tojson) != \"\"))) as $e | $v | with_entries(.)", &[]),
];

#[test]
fn an_encoder_in_another_body_keeps_the_answer_8174() -> Result<()> {
    for &(doc, filter, flags) in ENCODED_IN_A_BODY {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}: {stdout}");
    }
    // A body of navigation changes nothing, so the later read is still refused, as in yq.
    let (_, stderr, code) = run_yq_stdin_with_stderr(
        ".y as $v | (.a | with_entries(.)) as $e | $v | with_entries(.)",
        D1,
        &[],
    )?;
    assert_eq!((stderr.trim_end(), code), ("Error:  has no keys", 1));
    // `-i` writes the answer, as main and yq do.
    let mut file = NamedTempFile::new()?;
    file.write_all(D1.as_bytes())?;
    let path = file.path().to_str().expect("utf-8 path");
    let filter =
        ".y as $v | (.a | with_entries(select(($v | tojson) != \"\"))) as $e | $v | with_entries(.value = 2)";
    assert_eq!(run_yq_file(filter, path, &["-i"])?.1, 0);
    Ok(())
}

#[test]
fn where_yq_answers_nothing_new_is_raised_8174() -> Result<()> {
    for &(doc, filter) in YQ_ANSWERS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}: {stdout}");
    }
    Ok(())
}

/// yq raises `has no keys` for each of these too, and they still answer here, as
/// `limitations.md` records.
const LEFT: &[&str] = &[
    // Scoped or non-direct writes, so the node may no longer be an alias to yq.
    "(.zz = 1) as $x | .y | with_entries(.)",
    "del(.a) as $x | .y | with_entries(.)",
    "sort_keys(.) | .y | with_entries(.)",
    // A write inside the body, with something that can read the node after it.
    "(.a, .y) | with_entries(.value = 2)",
    "(. | with_entries(.value = 2)) as $q | .y | with_entries(.)",
    // A body that is not navigation, beside another reader or reading a variable.
    ".y as $v | (.a | with_entries(select(($v | tojson) != \"\"))) as $e | .y | with_entries(.)",
    ".y as $v | $v | with_entries(select(($v | tojson) != \"\"))",
    // `parent`, `eval` or a metadata write inside the body.
    ".y | with_entries(.value = parent)",
    ".y | with_entries(.value = eval(\"1\"))",
    ".y | with_entries(.value style=\"flow\")",
    // Any stage other than navigation, even where yq reads the alias as it is.
    ".y | select(true) | with_entries(.)",
    ".y // \"d\" | with_entries(.)",
    ".l | map(with_entries(.))",
    "{\"o\": (.y | with_entries(.))}",
    ".. | select(kind == \"alias\") | with_entries(.)",
    "length as $n | .y | with_entries(.)",
    // The node is copied before `with_entries` reads it.
    ".y | map_values(.) | with_entries(.)",
    "(.y + {}) | with_entries(.)",
    // `to_entries` still reads the anchored value (#7111).
    ".y | to_entries",
];

#[test]
fn the_recorded_gaps_still_answer_8174() -> Result<()> {
    for filter in LEFT {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, MAP, &[])?;
        assert_eq!((stderr.as_str(), code), ("", 0), "{filter}: {stdout}");
    }
    // #8523 closed `--eval-all` / `ea`: the source resolver reports the alias so `ea` refuses as
    // yq v4.53.3 does (`Error:  has no keys`), while `--slurp` still reads owned values.
    assert_eq!(
        run_yq_stdin_with_stderr(".y | with_entries(.)", MAP, &["ea", "-o=json", "-I=0"])?,
        (String::new(), "Error:  has no keys\n".to_string(), 1)
    );
    assert_eq!(
        run_yq_stdin(
            ".[0].y | with_entries(.)",
            MAP,
            &["--slurp", "-o=json", "-I=0"]
        )?,
        ("{\"p\":1,\"q\":{\"r\":2}}\n".to_string(), 0)
    );
    Ok(())
}

#[test]
fn jq_mode_and_json_input_are_unchanged_8174() -> Result<()> {
    let json = r#"{"a":{"p":1},"y":{"p":1}}"#;
    let mut file = NamedTempFile::new()?;
    file.write_all(json.as_bytes())?;
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["jq", "-c", ".y | with_entries(.)"])
        .arg(file.path())
        .output()?;
    assert_eq!(String::from_utf8(output.stdout)?, "{\"p\":1}\n");
    assert_eq!(
        run_yq_stdin(
            ".y | with_entries(.)",
            json,
            &["-p=json", "-o=json", "-I=0"]
        )?,
        ("{\"p\":1}\n".to_string(), 0)
    );
    Ok(())
}
