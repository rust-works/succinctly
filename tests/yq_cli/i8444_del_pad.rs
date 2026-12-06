//! #8444 (part D): a `del()` walk pads the sequence it indexes past its end with `null`, as yq's
//! does, for a computed slice bound as for a literal one, and still evaluates no bound of a slice
//! whose target the document does not hold (#4461). A computed bound (`$i`, `(1+0)`, `error("y")`,
//! a generator) used to leave the document as it was, and an index into a `null` on the way to the
//! target (`.a[2][0].b`) evaluated the bound. Every row was captured from yq v4.53.3 (Homebrew,
//! `-o=json -I=0` unless noted).

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_files, run_yq_stdin_with_stderr};

/// The document after the `del`, exit 0, as in yq.
#[test]
fn a_del_walk_pads_for_a_computed_slice_bound_8444() -> Result<()> {
    for (filter, doc, out) in [
        (
            "del(.[1].a[error(\"y\"):])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        ("del(.[1].a[1:])", "- a: [1, 2]\n", "[{\"a\":[1,2]},null]\n"),
        (
            "1 as $i | del(.[1].a[$i:])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "del(.[1].a[(1+0):])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "del(.[1].a[(length):])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "del(.[3].a[error(\"y\"):])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null,null,null]\n",
        ),
        (
            "del(.[3].a[1:])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null,null,null]\n",
        ),
        (
            "del(.[1].a[(0,1):2])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "del(.[1].a[:error(\"y\")])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "del(.a[3].b[error(\"y\"):])",
            "a: [1]\n",
            "{\"a\":[1,null,null,null]}\n",
        ),
        (
            "del(.a[3].b[1:])",
            "a: [1]\n",
            "{\"a\":[1,null,null,null]}\n",
        ),
        (
            "del(.a[3].b[(0,1):2])",
            "a: [1]\n",
            "{\"a\":[1,null,null,null]}\n",
        ),
        ("del(.a[0].b[error(\"y\"):])", "a: [1]\n", "{\"a\":[1]}\n"),
        ("del(.b[error(\"y\"):])", "a: [1]\n", "{\"a\":[1]}\n"),
        (
            ".[1].a[1:] = [1]",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},{\"a\":null}]\n",
        ),
        (
            "del(.[1].a[error(\"y\"):]) | length",
            "- a: [1, 2]\n",
            "2\n",
        ),
        (
            "del(.b[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.b[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.x.y[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.x.y[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.s.t[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.s.t[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.a[0].b[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.a[0].b[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.m[0][1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.m[0][error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.n.q[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.n.q[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.a[3].b[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1,null,null,null],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.a[3].b[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1,null,null,null],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.a[2][0].b[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1,null,[null]],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.a[2][0].b[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1,null,[null]],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.n[2].b[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":[null,null,null]}\n",
        ),
        (
            "del(.n[2].b[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":[null,null,null]}\n",
        ),
        (
            "del(.m.q[1:])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "del(.m.q[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
            "{\"a\":[1],\"m\":{\"p\":1},\"s\":\"str\",\"n\":null}\n",
        ),
        (
            "1 as $i | del(.[1].a[1:])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[1:] | select(true))",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[$i:] | .[0])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[$i:][0])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[$i:] | select(true))",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[$i:] | .x)",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[error(\"y\"):])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[error(\"y\"):] | .[0])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[error(\"y\"):][0])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[error(\"y\"):] | select(true))",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[error(\"y\"):] | .x)",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[1].a[$i:], .[2].a[$i:])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null,null]\n",
        ),
        (
            "1 as $i | del(.[1].a[$i:]?)",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "1 as $i | del(.[].a[$i:])",
            "- a: [1, 2]\n- b: 1\n",
            "[{},{\"b\":1}]\n",
        ),
        (
            "1 as $i | del(.[1].a[$i:][$i:])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "del(.[1].a[error(\"y\"):][error(\"x\"):])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        (
            "del(.[1].a[1:][1:])",
            "- a: [1, 2]\n",
            "[{\"a\":[1,2]},null]\n",
        ),
        ("1 as $i | del(.[0].a[$i:])", "- a: [1, 2]\n", "[{}]\n"),
        ("del(.a[0].b[(0,1):2])", "a: []\n", "{\"a\":[null]}\n"),
        ("del(.a[0].b[(0,1):2])", "a: null\n", "{\"a\":[null]}\n"),
        ("del(.a[(0,1):2])", "b: 1\n", "{\"b\":1}\n"),
        ("del(.a.b[(0,1):2])", "a: null\n", "{\"a\":null}\n"),
        (".a.b[(0,1):2] | key", "a: 1\n", ""),
        ("del(.a[0].b[error(\"y\"):])", "a: []\n", "{\"a\":[null]}\n"),
        (
            "1 as $i | del(.a[0].b[$i:])",
            "a: null\n",
            "{\"a\":[null]}\n",
        ),
        (
            "del(.a[2][0].b[error(\"y\"):])",
            "a: null\n",
            "{\"a\":[null,null,[null]]}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Rows that raise in yq raise here too (exit 1; the wording can differ, as recorded elsewhere).
#[test]
fn a_del_walk_still_raises_where_yq_does_8444() -> Result<()> {
    for (filter, doc) in [
        (".[1].a[error(\"y\"):] = [1]", "- a: [1, 2]\n"),
        ("del(.[-3].a[error(\"y\"):])", "- a: [1, 2]\n"),
        ("del(.[-3].a[1:])", "- a: [1, 2]\n"),
        ("del(.a.x[1:])", "a: [1]\nm: {p: 1}\ns: str\nn: null\n"),
        (
            "del(.a.x[error(\"y\"):])",
            "a: [1]\nm: {p: 1}\ns: str\nn: null\n",
        ),
        ("1 as $i | del(.[1].a[1:] | error(\"z\"))", "- a: [1, 2]\n"),
        ("del(.[0].a[error(\"y\"):])", "- a: [1, 2]\n"),
        ("del(.a[-5].b[(0,1):2])", "a: [1]\n"),
        (".a.b[(0,1):2] | key", "a: [1, 2, 3]\n"),
        ("del(.a[0][(0,1):2])", "a: [[1, 2, 3]]\n"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}: {stderr}");
    }
    Ok(())
}

/// YAML output and `-i` show the same padded slot.
#[test]
fn a_padded_del_writes_the_null_slot_8444() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("del(.[1].a[error(\"y\"):])", "- a: [1, 2]\n", &[])?;
    assert_eq!(
        (stdout.as_str(), stderr.as_str(), code),
        ("- a: [1, 2]\n- null\n", "", 0)
    );
    let mut file = NamedTempFile::new()?;
    writeln!(file, "- a: [1, 2]")?;
    let (_, stderr, code) = run_yq_files("1 as $i | del(.[1].a[$i:])", &[file.path()], &["-i"])?;
    assert_eq!(code, 0, "{stderr}");
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "- a: [1, 2]\n- null\n"
    );
    Ok(())
}

/// A comma of `del()` targets, one of which walks through an alias and ends in a slice, pads and
/// deletes in the anchor's node, so the alias stays shared (`*anc` in YAML), as in yq.
#[test]
fn a_comma_del_through_an_alias_keeps_it_shared_8444() -> Result<()> {
    let pair = "x: &anc [1, 2]\ny: *anc\n";
    let nested = "x: &anc [{q: [1, 2]}, 5]\ny: *anc\n";
    for (filter, doc, out) in [
        (
            "1 as $i | del(.y[2].q[$i:], .x[0])",
            pair,
            "{\"x\":[2,null],\"y\":[2,null]}\n",
        ),
        (
            "del(.y[2].q[1:], .x[0])",
            pair,
            "{\"x\":[2,null],\"y\":[2,null]}\n",
        ),
        (
            "1 as $i | del(.x[0], .y[2].q[$i:])",
            pair,
            "{\"x\":[2,null],\"y\":[2,null]}\n",
        ),
        (
            "1 as $i | del(.y[3].q[$i:], .y[0])",
            pair,
            "{\"x\":[2,null,null],\"y\":[2,null,null]}\n",
        ),
        (
            "1 as $i | del(.y[2].q[$i:], .z)",
            pair,
            "{\"x\":[1,2,null],\"y\":[1,2,null]}\n",
        ),
        (
            "1 as $i | del(.y[0].q[$i:], .x[1])",
            nested,
            "{\"x\":[{}],\"y\":[{}]}\n",
        ),
        (
            "1 as $i | del(.y[0].q[$i:], .y[0].r[$i:])",
            nested,
            "{\"x\":[{},5],\"y\":[{},5]}\n",
        ),
        (
            "1 as $i | del(.y[0].q[$i:], .x[0].q[0])",
            nested,
            "{\"x\":[{},5],\"y\":[{},5]}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
    }
    for (filter, doc, out) in [
        (
            "1 as $i | del(.y[2].q[$i:], .x[0])",
            pair,
            "x: &anc [2, null]\ny: *anc\n",
        ),
        (
            "1 as $i | del(.y[0].q[$i:], .y[0].r[$i:])",
            nested,
            "x: &anc [{}, 5]\ny: *anc\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
        let mut file = NamedTempFile::new()?;
        write!(file, "{doc}")?;
        let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(std::fs::read_to_string(file.path())?, out, "{filter} -i");
    }
    Ok(())
}

/// A comma `del()` that deletes an anchor's position, or a container holding it, and also reaches
/// below it through an alias deletes from the shared node first, so the alias position keeps that
/// node with the deletion made, as in yq. The redirected target used to be subsumed by the
/// anchor's deletion and lost, so `del(.x, .y[0])` kept `y: [1, 2]`. yq's YAML output here is a
/// dangling `y: *anc` it cannot read back, so its JSON is matched, and the YAML here (stdout and
/// `-i`) prints the value.
#[test]
fn a_comma_del_that_deletes_the_anchor_keeps_the_alias_writes_8444() -> Result<()> {
    let pair = "x: &anc [1, 2]\ny: *anc\n";
    let mapping = "x: &anc {k: [1, 2]}\ny: *anc\n";
    let nested = "x: &anc [[1, 2]]\ny: *anc\n";
    let inside = "o: {x: &anc [1, 2]}\ny: *anc\n";
    let two = "x: &out [1, &in [2, 3]]\ny: *out\nz: *in\n";
    for (filter, doc, out) in [
        ("del(.x, .y[2].q[1:])", pair, "{\"y\":[1,2,null]}\n"),
        ("del(.y[2].q[1:], .x)", pair, "{\"y\":[1,2,null]}\n"),
        (
            "1 as $i | del(.x, .y[2].q[$i:])",
            pair,
            "{\"y\":[1,2,null]}\n",
        ),
        (
            ".x = [7] | del(.x, .y[2].q[1:])",
            pair,
            "{\"y\":[7,null,null]}\n",
        ),
        (
            "del(.x, .y[3].q[1:], .y[0])",
            pair,
            "{\"y\":[2,null,null]}\n",
        ),
        ("del(.x, .y[0])", pair, "{\"y\":[2]}\n"),
        ("del(.y[0], .x)", pair, "{\"y\":[2]}\n"),
        ("del(.x, .y[0], .y[1])", pair, "{\"y\":[]}\n"),
        ("del(.x, .y[-1])", pair, "{\"y\":[1]}\n"),
        ("del(.x, .y[2])", pair, "{\"y\":[1,2]}\n"),
        ("del(.x, .y)", pair, "{}\n"),
        (
            "del(.x, .y.k[3].q[1:])",
            mapping,
            "{\"y\":{\"k\":[1,2,null,null]}}\n",
        ),
        ("del(.x, .y.k[0])", mapping, "{\"y\":{\"k\":[2]}}\n"),
        ("del(.y.k, .x)", mapping, "{\"y\":{}}\n"),
        (
            "del(.x, .y[0][3].q[1:])",
            nested,
            "{\"y\":[[1,2,null,null]]}\n",
        ),
        ("del(.x, .y[0][0])", nested, "{\"y\":[[2]]}\n"),
        ("del(.o, .y[0])", inside, "{\"y\":[2]}\n"),
        ("del(.o, .y[2].q[1:])", inside, "{\"y\":[1,2,null]}\n"),
        ("del(.o.x, .y[1])", inside, "{\"o\":{},\"y\":[1]}\n"),
        ("del(.x, .z[0])", two, "{\"y\":[1,[3]],\"z\":[3]}\n"),
        ("del(.x, .y[0])", two, "{\"y\":[[2,3]],\"z\":[2,3]}\n"),
        ("del(.x, .y[1][0])", two, "{\"y\":[1,[3]],\"z\":[3]}\n"),
        ("del(.x, .y[1], .z[0])", two, "{\"y\":[1],\"z\":[3]}\n"),
        (
            "del(.x[1], .z[0])",
            two,
            "{\"x\":[1],\"y\":[1],\"z\":[3]}\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter} over {doc:?}"
        );
    }
    for (filter, doc, out) in [
        ("del(.x, .y[0])", pair, "y:\n  - 2\n"),
        (
            "del(.x, .y.k[3].q[1:])",
            mapping,
            "y:\n  k: [1, 2, null, null]\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, "", 0),
            "{filter}"
        );
        let mut file = NamedTempFile::new()?;
        write!(file, "{doc}")?;
        let (_, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(code, 0, "{filter}: {stderr}");
        assert_eq!(std::fs::read_to_string(file.path())?, out, "{filter} -i");
    }
    Ok(())
}
