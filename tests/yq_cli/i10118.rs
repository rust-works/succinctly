//! #10118: a whole program that is a fold over the document (`.l[] as $x ireduce (.; .k = $x)`)
//! printed the document without its comments, quoting, anchors and flow style, and did not reach an
//! alias of a node it wrote. Every expected value was captured from yq v4.53.3, but for the YAML of
//! `a_merge_key_keeps_the_fold_as_written_10118` and `other_folds_print_as_before_10118`, which pin
//! what the folds still left as written print.

use crate::{run_yq_file, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::fs::{read_to_string, write};
use tempfile::NamedTempFile;

const ALIASED: &str = "# h\nl: [p, \"q\"] # ll\nz: &z {p: 1}\ny: *z\n";
const MARKED: &str = "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n\n# above k\nk: \"old\" # kc\ns: [0]\n";
const NESTED: &str = "l:\n  - n: \"a\" # na\n  - n: b\nz:\n  p: 0x1F # hex\n";
const TAGGED: &str = "l: [!!str 5, x]\nz: !t {p: !!int \"3\"}\nk: !foo v\n";
const MERGED: &str =
    "a: &a {p: 1, j: 5} # c\nz: {k: 3, <<: *a, p: 9}\nl: []\n---\nz: [\"q\"] # d\nl: []\n";
const TWO: &str = "# h\nl: [\"a\"]\nz: {p: \"1\"}\n---\n# h2\nl: ['b', c]\nz: {p: 2} # c\n";

fn check(args: &[&str], rows: &[(&str, &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        if (code, out.as_str(), err.as_str()) != (0, *want, "") {
            wrong.push(format!("{filter}: {out:?}, expected {want:?} {err}"));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn a_fold_keeps_the_document_10118() -> Result<()> {
    check(&[], &[
        (ALIASED, ".l[] as $x ireduce (.; .z.q = 5)", "# h\nl: [p, \"q\"] # ll\nz: &z {p: 1, q: 5}\ny: *z\n"),
        (ALIASED, ".l[] as $x ireduce (.; .z.p = $x)", "# h\nl: [p, \"q\"] # ll\nz: &z {p: \"q\"}\ny: *z\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k += [$x])", "# h\nl: [p, \"q\"] # ll\nz: &z {p: 1}\ny: *z\nk:\n  - p\n  - \"q\"\n"),
        (ALIASED, ".l as $x ireduce (.; .k = 1 | .z.p = 2)", "# h\nl: [p, \"q\"] # ll\nz: &z {p: 2}\ny: *z\nk: 1\n"),
        (MARKED, ".l[] as $x ireduce (.; .z.p = $x)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"b\", # two\n  r: [1, 2]} # zc\n# above k\nk: \"old\" # kc\ns: [0]\n"),
        (MARKED, ".l[0] as $x ireduce (.; .new = $x)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"old\" # kc\ns: [0]\nnew: a # one\n"),
        (MARKED, ".l[] as $x ireduce (.; .k = \"n\" + $x)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"nb\" # kc\ns: [0]\n"),
        (MARKED, ".l[] as $x ireduce (.; .k += $x)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"oldab\" # kc\ns: [0]\n"),
        (MARKED, ".l[] as $x ireduce (.; .k |= . + $x)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"oldab\" # kc\ns: [0]\n"),
        (MARKED, ".l[] as $x ireduce (.; .k |= \"w\")", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"w\" # kc\ns: [0]\n"),
        (MARKED, ".l[1] as $x ireduce (.; del(.k))", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\ns: [0]\n"),
        (MARKED, ".l[] as $x ireduce (.; .z.r = .z.r + [3])", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2, 3, 3]} # zc\n# above k\nk: \"old\" # kc\ns: [0]\n"),
        (MARKED, ".l[0] as $x ireduce (.; .k = [])", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: [] # kc\ns: [0]\n"),
        (MARKED, ".l[0] as $x ireduce (.; .z = {})", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {} # zc\n# above k\nk: \"old\" # kc\ns: [0]\n"),
        (MARKED, ".l[0] as $x ireduce (.; .k = null | .s[0] = 3 | .n = 1)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: null # kc\ns: [3]\nn: 1\n"),
        (MARKED, ".l[] as $x ireduce (.; .s[0] += 1 | .k += $x)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"oldab\" # kc\ns: [2]\n"),
        (MARKED, ".l[0] as $x ireduce (.; .s[0] -= 2)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"old\" # kc\ns: [-2]\n"),
        (MARKED, ".l[0] as $x ireduce (.; .s[0] |= . * 2)", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"old\" # kc\ns: [0]\n"),
        (MARKED, "(.l[0] as $x ireduce (.; (.s[0] = 7)))", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"old\" # kc\ns: [7]\n"),
        (MARKED, ".l[] as $x ireduce (.; .m += [{\"n\": 1}, 2])", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2]} # zc\n# above k\nk: \"old\" # kc\ns: [0]\nm:\n  - n: 1\n  - 2\n  - n: 1\n  - 2\n"),
        (MARKED, ".l[0] as $x ireduce (.; .z += {\"q\": 1})", "# top\nl:\n  - a # one\n  - 'b' # two\nz: {p: \"1\", r: [1, 2], q: 1} # zc\n# above k\nk: \"old\" # kc\ns: [0]\n"),
        (NESTED, ".l[] as $x ireduce (.; .z.p = $x.n)", "l:\n  - n: \"a\" # na\n  - n: b\nz:\n  p: \"b\" # na\n"),
        (NESTED, ".l[] as $x ireduce (.; .z.p += 1)", "l:\n  - n: \"a\" # na\n  - n: b\nz:\n  p: 0x21 # hex\n"),
        (NESTED, ".l[].n as $x ireduce (.; .z.q = $x)", "l:\n  - n: \"a\" # na\n  - n: b\nz:\n  p: 0x1F # hex\n  q: \"b\" # na\n"),
        (TAGGED, ".l[1] as $x ireduce (.; .k = 1)", "l: [!!str 5, x]\nz: !t {p: !!int \"3\"}\nk: !foo 1\n"),
        (TAGGED, ".l[1] as $x ireduce (.; .z.q = 1)", "l: [!!str 5, x]\nz: !t {p: !!int \"3\", q: 1}\nk: !foo v\n"),
        (TWO, ".l[] as $x ireduce (.; .z.q = 4)", "# h\nl: [\"a\"]\nz: {p: \"1\", q: 4}\n---\n# h2\nl: ['b', c]\nz: {p: 2, q: 4} # c\n"),
        ("# h\nl: [] # c\nk: \"x\"\n", ".l[] as $x ireduce (.; .k = $x)", "# h\nl: [] # c\nk: \"x\"\n"),
        ("# h\n- \"a\" # c\n- {p: 'x'}\n", ".[0] as $x ireduce (.; .[1].q = 2)", "# h\n- \"a\" # c\n- {p: 'x', q: 2}\n"),
    ])
}

/// The value of an alias follows a write to its anchor, in JSON as in YAML.
#[test]
#[rustfmt::skip]
fn an_alias_follows_the_fold_10118() -> Result<()> {
    check(&["-o=json", "-I0"], &[
        (ALIASED, ".l[] as $x ireduce (.; .z.p = 5)", "{\"l\":[\"p\",\"q\"],\"z\":{\"p\":5},\"y\":{\"p\":5}}\n"),
        (ALIASED, ".l[] as $x ireduce (.; .z.p = $x)", "{\"l\":[\"p\",\"q\"],\"z\":{\"p\":\"q\"},\"y\":{\"p\":\"q\"}}\n"),
        (ALIASED, ".l[] as $x ireduce (.; .z.q += 1)", "{\"l\":[\"p\",\"q\"],\"z\":{\"p\":1,\"q\":2},\"y\":{\"p\":1,\"q\":2}}\n"),
        (ALIASED, ".l as $x ireduce (.; del(.z.p))", "{\"l\":[\"p\",\"q\"],\"z\":{},\"y\":{}}\n"),
    ])
}

#[test]
fn a_fold_written_in_place_10118() -> Result<()> {
    let file = NamedTempFile::new()?;
    let path = file.path().to_str().unwrap();
    write(path, ALIASED)?;
    let (out, code) = run_yq_file(".l[] as $x ireduce (.; .z.p = $x)", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(
        read_to_string(path)?,
        "# h\nl: [p, \"q\"] # ll\nz: &z {p: \"q\"}\ny: *z\n"
    );
    Ok(())
}

/// A file with a merge key keeps the fold as written, for every document of it: an update iterates
/// the mapping that holds the key in another order. The values are yq's, which also keeps the
/// presentation.
#[test]
#[rustfmt::skip]
fn a_merge_key_keeps_the_fold_as_written_10118() -> Result<()> {
    check(&["-o=json", "-I0"], &[
        (MERGED, ".z[] as $x ireduce (.; .t = $x)", "{\"a\":{\"p\":1,\"j\":5},\"z\":{\"k\":3,\"j\":5,\"p\":9},\"l\":[],\"t\":5}\n{\"z\":[\"q\"],\"l\":[],\"t\":\"q\"}\n"),
        (MERGED, ".z[] as $x ireduce (.; .l += [$x])", "{\"a\":{\"p\":1,\"j\":5},\"z\":{\"k\":3,\"j\":5,\"p\":9},\"l\":[3,9,5]}\n{\"z\":[\"q\"],\"l\":[\"q\"]}\n"),
    ])?;
    check(&[], &[
        (MERGED, ".z[] as $x ireduce (.; .l += [$x])", "a:\n  p: 1\n  j: 5\nz:\n  k: 3\n  j: 5\n  p: 9\nl:\n  - 3\n  - 9\n  - 5\n---\nz:\n  - q\nl:\n  - q\n"),
    ])
}

/// The fold prints the same behind an `-o` encoder, and over JSON, which has nothing to keep.
#[test]
#[rustfmt::skip]
fn a_fold_over_or_into_another_format_10118() -> Result<()> {
    check(&["-o=props"], &[
        ("# h\nl: [1, 2] # ll\nz: {p: 1}\n", ".l[] as $x ireduce (.; .z.p = $x)", "# h\nl.0 = 1\nl.1 = 2\nz.p = 2\n"),
    ])?;
    check(&["-p=json"], &[
        ("{\"z\": [1.50, \"a\"], \"l\": []}\n{\"z\": [\"b\"], \"l\": [1]}\n", ".z[] as $x ireduce (.; .l += [$x])", "z:\n  - 1.5\n  - a\nl:\n  - 1.5\n  - a\n---\nz:\n  - b\nl:\n  - 1\n  - b\n"),
    ])
}

/// A write that may move or rebuild the items of a sequence, that reads more than the loop variable,
/// or that is not one path of the document, and a fold beside other stages.
#[test]
#[rustfmt::skip]
fn other_folds_print_as_before_10118() -> Result<()> {
    check(&[], &[
        (ALIASED, ".l[] as $x ireduce (.; .z.1 = $x)", "l:\n  - p\n  - q\nz:\n  p: 1\n  \"1\": q\ny:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .[$x] = 1)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\np: 1\nq: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k = ($x | length))", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .z[] = 2)", "l:\n  - p\n  - q\nz:\n  p: 2\ny:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; del(.k) | .k = 1)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; del(.l[0]))", "l: []\nz:\n  p: 1\ny:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k = null | .k += [$x])", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk:\n  - q\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k = [$x])", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk:\n  - q\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k = $x | .n = 2)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: q\nn: 2\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k |= $x)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: q\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k -= [5])", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: []\n"),
        (ALIASED, ".l[] as $x ireduce (.; .[\"z*\"] = 2)", "l:\n  - p\n  - q\nz: 2\ny:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k += {(.l[0]): 1})", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k |= . - $x.p)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: null\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k += $z + 1)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: 2\n"),
        (ALIASED, ".l[] as $x ireduce (.; .[\"<<\"] = $x)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\n\"<<\": q\n"),
        (ALIASED, ".l[] as $x ireduce (.; .z[\"<<\"] = 2)", "l:\n  - p\n  - q\nz:\n  p: 1\n  \"<<\": 2\ny:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .z += {\"<<\": 3})", "l:\n  - p\n  - q\nz:\n  p: 1\n  \"<<\": 3\ny:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .k += [{\"<<\": $x}])", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk:\n  - \"<<\": p\n  - \"<<\": q\n"),
        (ALIASED, ".l[] as $x ireduce (.; .)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\n"),
        (ALIASED, ".l[] as $x ireduce (.; .l = [] | .l[0] += 1)", "l:\n  - 1\nz:\n  p: 1\ny:\n  p: 1\n"),
        (ALIASED, "(.l[] | select(. == \"q\")) as $x ireduce (.; .k = 1)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: 1\n"),
        (ALIASED, "(.l[] as $x ireduce (.; .k = 1)) | .n = 2", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: 1\nn: 2\n"),
        (ALIASED, ".l[] as $x ireduce ({}; .k = $x)", "k: q\n"),
    ])?;
    check(&["--eval-all"], &[
        (ALIASED, ".l[] as $x ireduce (.; .k = $x)", "l:\n  - p\n  - q\nz:\n  p: 1\ny:\n  p: 1\nk: q\n"),
    ])
}
