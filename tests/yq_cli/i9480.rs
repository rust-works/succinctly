//! #9480: `group_by(f)` keeps each member's YAML presentation — comments, flow style, anchors,
//! explicit tags, block scalar styles, and quoting — across direct reads, piped/constructed
//! sequences, position/metadata keys, `--eval-all`, `-P`, and in-place updates while enforcing
//! anchor soundness and never matching members by value.
//! Every expected output was captured live from yq v4.53.3.

use std::io::Write;

use anyhow::Result;

use crate::{run_yq_files, run_yq_stdin};

const REPRO: &str = "\
- {k: a, v: 1} # one
- &x {k: b, v: \"2\"}
- k: a
  v: !!str 3
";

const NESTED: &str = "\
# doc head
items:
  # before first
  - {k: a, v: 1} # one
  # before second
  - &x {k: b, v: \"2\"} # two
  # before third
  - k: a
    v: !!str 3 # three
# doc foot
";

const SCALARS: &str = "\
- &a \"x\" # c1
- 'y' # c2
- !!str 1 # c3
- !custom x # c4
- |
  hello
  world
- |-
  hello
  world
";

const DUPS: &str = "\
- {k: a, v: 1} # first
- {k: b, v: 2} # mid
- {k: a, v: 1} # second
";

const SPELLED: &str = "- ~ # tilde\n- null # nullword\n- True # captrue\n- true # lowtrue\n";

const GROUPED_REPRO: &str = "\
- - {k: a, v: 1} # one
  - k: a
    v: !!str 3
- - &x {k: b, v: \"2\"}
";

const GROUPED_BY_KEY: &str = "\
- - {k: a, v: 1} # one
- - &x {k: b, v: \"2\"}
- - k: a
    v: !!str 3
";

fn check(rows: &[(&str, &str, &[&str], &str)]) -> Result<()> {
    for (doc, filter, flags, want) in rows {
        let (stdout, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "`{filter}` ({flags:?})"
        );
        if !flags.contains(&"-o=json") {
            let (json, rc) = run_yq_stdin(".", &stdout, &["-o=json", "-I=0"])?;
            assert_eq!(rc, 0, "`{filter}` output must read back cleanly: {json}");
        }
    }
    Ok(())
}

#[test]
fn group_by_preserves_member_presentation_on_reads_and_pipes_9480() -> Result<()> {
    check(&[
        (REPRO, "group_by(.k)", &[], GROUPED_REPRO),
        (REPRO, "group_by(.k) | .[0]", &[], "- {k: a, v: 1} # one\n- k: a\n  v: !!str 3\n"),
        (REPRO, "group_by(.k) | .[0][1]", &[], "k: a\nv: !!str 3\n"),
        (REPRO, "group_by(.k) | .[]", &[], "- {k: a, v: 1} # one\n- k: a\n  v: !!str 3\n- &x {k: b, v: \"2\"}\n"),
        (REPRO, "group_by(.k) | map(.[0])", &[], "- {k: a, v: 1} # one\n- &x {k: b, v: \"2\"}\n"),
        (REPRO, "group_by(.k) | reverse", &[], "- - &x {k: b, v: \"2\"}\n- - {k: a, v: 1} # one\n  - k: a\n    v: !!str 3\n"),
        (REPRO, "{\"g\": group_by(.k)}", &[], "g:\n  - - {k: a, v: 1} # one\n    - k: a\n      v: !!str 3\n  - - &x {k: b, v: \"2\"}\n"),
        (REPRO, "group_by(key)", &[], GROUPED_BY_KEY),
        (REPRO, "[.[]] | group_by(.k)", &[], GROUPED_REPRO),
        (REPRO, "[.[]] | group_by(key)", &[], GROUPED_BY_KEY),
        (REPRO, "sort_by(.v) | group_by(.k)", &[], GROUPED_REPRO),
        (NESTED, ".items | group_by(.k)", &[], "- # before first\n  - {k: a, v: 1} # one\n  # before third\n  - k: a\n    v: !!str 3 # three\n- # before second\n  - &x {k: b, v: \"2\"} # two\n"),
        ("# doc head\n- {k: a, v: 1} # one\n- &x {k: b, v: \"2\"}\n- k: a\n  v: !!str 3\n# doc foot\n", "group_by(.k)", &[], GROUPED_REPRO),
        ("[{k: a, v: 1}, {k: b, v: 2}, {k: a, v: 3}]\n", "group_by(.k)", &[], "- - {k: a, v: 1}\n  - {k: a, v: 3}\n- - {k: b, v: 2}\n"),
        ("[]\n", "group_by(.k)", &[], "[]\n"),
        ("- {v: 1} # no k\n- {k: null, v: 2} # null k\n- {k: a, v: 3}\n", "group_by(.k)", &[], "- - {v: 1} # no k\n  - {k: null, v: 2} # null k\n- - {k: a, v: 3}\n"),
        ("- {k: a, x: 1, x: 2} # dup\n- {k: b, x: 3}\n", "group_by(.k)", &[], "- - {k: a, x: 1, x: 2} # dup\n- - {k: b, x: 3}\n"),
        (
            REPRO,
            "group_by(.k)",
            &["-o=json", "-I=0"],
            "[[{\"k\":\"a\",\"v\":1},{\"k\":\"a\",\"v\":\"3\"}],[{\"k\":\"b\",\"v\":\"2\"}]]\n",
        ),
        ("- k: a\n  v: 1 # one\n- &x {k: b, v: \"2\"}\n- k: a\n  v: !!str 3\n", "group_by(.k)", &["-P"], "- - k: a\n    v: 1 # one\n  - k: a\n    v: \"3\"\n- - &x\n    k: b\n    v: \"2\"\n"),
    ])
}

#[test]
fn group_by_preserves_scalars_duplicates_and_writes_9480() -> Result<()> {
    check(&[
        (SCALARS, "group_by(.)", &[], "- - &a \"x\" # c1\n  - !custom x # c4\n- - 'y' # c2\n- - !!str 1 # c3\n- - |\n    hello\n    world\n- - |-\n    hello\n    world\n"),
        (SCALARS, "group_by(tag)", &[], "- - &a \"x\" # c1\n  - 'y' # c2\n  - !!str 1 # c3\n  - |\n    hello\n    world\n  - |-\n    hello\n    world\n- - !custom x # c4\n"),
        (SPELLED, "group_by(.)", &[], "- - ~ # tilde\n- - null # nullword\n- - True # captrue\n- - true # lowtrue\n"),
        (SPELLED, "[.[]] | group_by(.)", &[], "- - ~ # tilde\n- - null # nullword\n- - True # captrue\n- - true # lowtrue\n"),
        (DUPS, "group_by(.k)", &[], "- - {k: a, v: 1} # first\n  - {k: a, v: 1} # second\n- - {k: b, v: 2} # mid\n"),
        ("- \"a\" # double\n- 'a' # single\n- a # plain\n", "group_by(.)", &[], "- - \"a\" # double\n  - 'a' # single\n  - a # plain\n"),
        (NESTED, ".items |= group_by(.k)", &[], "# doc head\nitems:\n  - # before first\n    - {k: a, v: 1} # one\n    # before third\n    - k: a\n      v: !!str 3 # three\n  - # before second\n    - &x {k: b, v: \"2\"} # two\n# doc foot\n"),
        ("items: [{k: a, v: 1}, {k: b, v: 2}] # list\n", ".items |= group_by(.k)", &[], "items: [[{k: a, v: 1}], [{k: b, v: 2}]] # list\n"),
        ("# doc head\n- {k: a, v: 1} # one\n- &x {k: b, v: \"2\"}\n- k: a\n  v: !!str 3\n# doc foot\n", ". |= group_by(.k)", &[], "# doc head\n- - {k: a, v: 1} # one\n  - k: a\n    v: !!str 3\n- - &x {k: b, v: \"2\"}\n# doc foot\n"),
        (REPRO, ".[0].v = 9 | group_by(.k)", &[], "- - {k: a, v: 9} # one\n  - k: a\n    v: !!str 3\n- - &x {k: b, v: \"2\"}\n"),
        (DUPS, ".[0].v = 1 | group_by(.k)", &[], "- - {k: a, v: 1} # first\n  - {k: a, v: 1} # second\n- - {k: b, v: 2} # mid\n"),
        ("items:\n  - \"a\" # first\n  - 'b' # mid\n  - a # second\n", ".items |= group_by(.)", &[], "items:\n  - - \"a\" # first\n    - a # second\n  - - 'b' # mid\n"),
        ("items:\n  - {v: 1} # no k\n  - {k: a, v: 2} # has k\n", ".items |= group_by(.k)", &[], "items:\n  - - {v: 1} # no k\n  - - {k: a, v: 2} # has k\n"),
        ("items:\n  - {k: a, v: 1} # one\n  - &x {k: b, v: \"2\"}\n  - k: a\n    v: !!str 3\n", ".items |= group_by(.k + \"!\")", &[], "items:\n  - - {k: a, v: 1} # one\n    - k: a\n      v: !!str 3\n  - - &x {k: b, v: \"2\"}\n"),
        ("items: &anc\n  - {k: a, v: 1} # one\n  - {k: b, v: 2} # two\ncopy: *anc\n", ".items |= group_by(.k)", &[], "items: &anc\n  - - {k: a, v: 1} # one\n  - - {k: b, v: 2} # two\ncopy: *anc\n"),
    ])
}

#[test]
fn group_by_aliases_and_eval_all_9480() -> Result<()> {
    check(&[
        (
            "- &x {k: a, v: 1} # orig\n- *x # alias\n- {k: b, v: 2}\n",
            "group_by(.k)",
            &[],
            "- - &x {k: a, v: 1} # orig\n  - *x # alias\n- - {k: b, v: 2}\n",
        ),
        (
            "- &x {k: a, v: 1}\n- {k: b, v: *x}\n- {k: a, v: 2}\n",
            "group_by(.k)",
            &[],
            "- - &x {k: a, v: 1}\n  - {k: a, v: 2}\n- - {k: b, v: *x}\n",
        ),
    ])?;
    // Soundness: an alias whose anchor lies outside the result or after it in group order is
    // expanded rather than emitted as a dangling `*x` that yq cannot read back.
    for (doc, filter, want_json) in [
        (
            "defs:\n  a: &x {k: a, v: 1}\nitems:\n  - *x\n  - {k: b, v: 2}\n",
            ".items | group_by(.k)",
            "[[{\"k\":\"a\",\"v\":1}],[{\"k\":\"b\",\"v\":2}]]\n",
        ),
        (
            "- {k: a, v: 1}\n- &x {k: b, v: 2}\n- {k: a, v: *x}\n",
            "group_by(.k)",
            "[[{\"k\":\"a\",\"v\":1},{\"k\":\"a\",\"v\":{\"k\":\"b\",\"v\":2}}],[{\"k\":\"b\",\"v\":2}]]\n",
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "`{filter}` failed");
        assert!(!stdout.contains("*x"), "dangling alias in `{filter}`: {stdout}");
        let (json, rc) = run_yq_stdin(".", &stdout, &["-o=json", "-I=0"])?;
        assert_eq!((json.as_str(), rc), (want_json, 0));
    }
    let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
    file.write_all(b"items:\n  - {k: a, v: 1} # d1\n  - {k: b, v: 2}\n---\nitems:\n  - &x {k: a, v: \"3\"} # d2\n")?;
    let (stdout, stderr, code) =
        run_yq_files("[.items[]] | group_by(.k)", &[file.path()], &["ea"])?;
    assert_eq!(
        (stdout.as_str(), code),
        (
            "- - {k: a, v: 1} # d1\n  - &x {k: a, v: \"3\"} # d2\n- - {k: b, v: 2}\n",
            0
        ),
        "ea: {stderr}"
    );
    for (doc, filter) in [
        ("- {k: a}\n", "group_by(error(\"e\"))"),
        ("- {k: a}\n", "[.[]] | group_by(error(\"e\"))"),
        ("items: {a: 1}\n", ".items |= group_by(.k)"),
    ] {
        let (_, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 1, "`{filter}` should fail");
    }
    Ok(())
}
