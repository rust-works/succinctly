//! #8281: a single YAML document read with `load(...)`, `env(...)`, or `from_yaml` now carries
//! live alias and merge-key identity into downstream pipe stages, so writes to an anchor or
//! through an alias or merge key update every node sharing that group, matching yq v4.53.3, while
//! keeping alias tables strictly scoped so they never leak across documents, sibling loads,
//! outer assignments, or non-YAML loads.
//!
//! Every expected output below was captured live from pinned `yq` v4.53.3.

use anyhow::Result;
use std::process::{Command, Stdio};
use tempfile::TempDir;

const FILES: &[(&str, &str)] = &[
    ("scalar.yaml", "b: &a 1\nc: *a\n"),
    ("map.yaml", "b: &x {d: 1}\nc: *x\n"),
    ("map2.yaml", "b: &y {k: 1}\nc: *y\n"),
    ("map_multi.yaml", "b: &x {d: 1}\nc: *x\ne: *x\n"),
    (
        "map_nested.yaml",
        "b: &x {inner: &y {k: 1}}\nc: *x\nd: *y\n",
    ),
    ("nested_child.yaml", "m:\n  p: &y {k: 1}\n  q: *y\n"),
    ("ext_map.yaml", "b: &x {k: 1}\nm:\n  p: *x\n  q: *x\n"),
    ("ext_scalar.yaml", "b: &x 1\nm:\n  p: *x\n  q: *x\n"),
    ("seq.yaml", "b: &s [1, 2]\nc: *s\n"),
    ("merge.yaml", "base: &m {k: 1}\nderived:\n  <<: *m\n"),
    (
        "merge_multi.yaml",
        "a: &a {k: 1, x: 1}\nb: &b {k: 2, y: 2}\nd:\n  <<: [*a, *b]\n",
    ),
    ("noalias.yaml", "b: {d: 1}\nc: {d: 1}\n"),
    ("noalias.json", "{\"b\":{\"d\":1},\"c\":{\"d\":1}}\n"),
    ("outer_shadow.yaml", "p: &a 9\nx: 0\nq: *a\n"),
    ("outer_noalias.yaml", "b: {d: 1}\nc: {d: 1}\n"),
    ("path_holder.yaml", "path: map.yaml\n"),
    (
        "multi_doc_map.yaml",
        "b: &x {d: 1}\nc: *x\n---\ne: &y {k: 2}\nf: *y\n",
    ),
    ("redeclared.yaml", "b: &a 1\nc: *a\nd: *a\ne: &a 2\nf: *a\n"),
    ("target.yaml", "old: 1\n"),
];

fn setup() -> Result<TempDir> {
    let dir = TempDir::new()?;
    for (name, text) in FILES {
        std::fs::write(dir.path().join(name), text)?;
    }
    Ok(dir)
}

fn run_yq(
    dir: &TempDir,
    args: &[&str],
    filter: &str,
    input: Option<&str>,
    envs: &[(&str, &str)],
) -> Result<String> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    cmd.arg("yq")
        .args(args)
        .current_dir(dir.path())
        .stdin(Stdio::null());
    for (k, v) in envs {
        cmd.env(k, v);
    }
    if input.is_none() {
        cmd.arg("-n");
    }
    cmd.arg(filter);
    cmd.args(input);
    let out = cmd.output()?;
    assert!(
        out.status.success(),
        "yq {args:?} {filter} over {input:?} failed: {out:?}"
    );
    Ok(String::from_utf8(out.stdout)?)
}

fn run_yq_ea(dir: &TempDir, args: &[&str], filter: &str, input: &str) -> Result<String> {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    cmd.arg("yq")
        .arg("ea")
        .args(args)
        .arg(filter)
        .arg(input)
        .current_dir(dir.path())
        .stdin(Stdio::null());
    let out = cmd.output()?;
    assert!(
        out.status.success(),
        "yq ea {args:?} {filter} {input} failed: {out:?}"
    );
    Ok(String::from_utf8(out.stdout)?)
}

#[test]
fn load_alias_identity_json_values_match_yq_8281() -> Result<()> {
    let dir = setup()?;
    let json_args = &["-o=json", "-I0"];
    let cases: &[(&[&str], &str, Option<&str>, &str)] = &[
        // Scalar anchor & alias
        (json_args, "load(\"scalar.yaml\") | .b = 2", None, "{\"b\":2,\"c\":2}\n"),
        (json_args, "load(\"scalar.yaml\") | .c = 2", None, "{\"b\":1,\"c\":2}\n"),
        (json_args, "load(\"scalar.yaml\") | .b |= . + 1", None, "{\"b\":2,\"c\":2}\n"),
        (json_args, "load(\"scalar.yaml\") | .b = 2 | .c", None, "2\n"),
        (json_args, "load(\"scalar.yaml\") | del(.b)", None, "{\"c\":1}\n"),
        (json_args, "load(\"scalar.yaml\") | del(.c)", None, "{\"b\":1}\n"),
        (json_args, "load(\"scalar.yaml\") | del(.b) | .c", None, "1\n"),
        // Mapping anchor & alias
        (json_args, "load(\"map.yaml\") | .c.d = 2", None, "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n"),
        (json_args, "load(\"map.yaml\") | .b.d = 2", None, "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n"),
        (
            json_args,
            "load(\"map.yaml\") | .c.e = 3",
            None,
            "{\"b\":{\"d\":1,\"e\":3},\"c\":{\"d\":1,\"e\":3}}\n",
        ),
        (json_args, "load(\"map.yaml\") | del(.c.d)", None, "{\"b\":{},\"c\":{}}\n"),
        (json_args, "load(\"map.yaml\") | del(.b.d)", None, "{\"b\":{},\"c\":{}}\n"),
        (json_args, "load(\"map.yaml\") | del(.b) | .c.d = 2", None, "{\"c\":{\"d\":2}}\n"),
        (
            json_args,
            "load(\"map.yaml\") | .c.d |= . + 10",
            None,
            "{\"b\":{\"d\":11},\"c\":{\"d\":11}}\n",
        ),
        (
            json_args,
            "load(\"map.yaml\") | .c |= (.d = 2)",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
        (json_args, "load(\"map.yaml\") | .c |= del(.d)", None, "{\"b\":{},\"c\":{}}\n"),
        (
            json_args,
            "load(\"map.yaml\") | setpath([\"c\", \"d\"]; 2)",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
        (
            json_args,
            "load(\"map.yaml\") | with(.c; .d = 2)",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
        // Rebinding alias vs rebinding anchor
        (
            json_args,
            "load(\"map.yaml\") | .c = {\"d\": 9}",
            None,
            "{\"b\":{\"d\":1},\"c\":{\"d\":9}}\n",
        ),
        (
            json_args,
            "load(\"map.yaml\") | .b = {\"d\": 9}",
            None,
            "{\"b\":{\"d\":9},\"c\":{\"d\":9}}\n",
        ),
        // Multi-alias, nested alias, child navigation, and redeclared anchor names
        (
            json_args,
            "load(\"map_multi.yaml\") | .c.d = 2",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2},\"e\":{\"d\":2}}\n",
        ),
        (
            json_args,
            "load(\"map_multi.yaml\") | .[].d += 1",
            None,
            "{\"b\":{\"d\":4},\"c\":{\"d\":4},\"e\":{\"d\":4}}\n",
        ),
        (
            json_args,
            "load(\"map_nested.yaml\") | .c.inner.k = 9",
            None,
            "{\"b\":{\"inner\":{\"k\":9}},\"c\":{\"inner\":{\"k\":9}},\"d\":{\"k\":9}}\n",
        ),
        (
            json_args,
            "load(\"map_nested.yaml\") | .d.k = 9",
            None,
            "{\"b\":{\"inner\":{\"k\":9}},\"c\":{\"inner\":{\"k\":9}},\"d\":{\"k\":9}}\n",
        ),
        (
            json_args,
            "load(\"nested_child.yaml\") | .m | .q.k = 2",
            None,
            "{\"p\":{\"k\":2},\"q\":{\"k\":2}}\n",
        ),
        // External-anchor sibling groups after subtree descent: through-writes mirror across
        // siblings while direct replacement/deletion stays positional.
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | .q.k = 2",
            None,
            "{\"p\":{\"k\":2},\"q\":{\"k\":2}}\n",
        ),
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | .p.k = 2",
            None,
            "{\"p\":{\"k\":2},\"q\":{\"k\":2}}\n",
        ),
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | .p |= (.k = 2)",
            None,
            "{\"p\":{\"k\":2},\"q\":{\"k\":2}}\n",
        ),
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | .[].k += 1",
            None,
            "{\"p\":{\"k\":3},\"q\":{\"k\":3}}\n",
        ),
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | del(.q.k)",
            None,
            "{\"p\":{},\"q\":{}}\n",
        ),
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | del(.p)",
            None,
            "{\"q\":{\"k\":1}}\n",
        ),
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | .p = {\"k\": 2}",
            None,
            "{\"p\":{\"k\":2},\"q\":{\"k\":1}}\n",
        ),
        (
            json_args,
            "load(\"ext_scalar.yaml\") | .m | .p = 2",
            None,
            "{\"p\":2,\"q\":1}\n",
        ),
        (
            json_args,
            "load(\"ext_map.yaml\") | .m | .p = {\"k\": 2} | .q.k = 9",
            None,
            "{\"p\":{\"k\":2},\"q\":{\"k\":9}}\n",
        ),
        (
            json_args,
            "\"b: &x {k: 1}\\nm:\\n  p: *x\\n  q: *x\\n\" | from_yaml | .m | .q.k = 2",
            None,
            "{\"p\":{\"k\":2},\"q\":{\"k\":2}}\n",
        ),
        (
            json_args,
            "load(\"scalar.yaml\") | .b = 2 | .c = 1",
            None,
            "{\"b\":2,\"c\":1}\n",
        ),
        (
            json_args,
            "load(\"redeclared.yaml\") | .b = 9",
            None,
            "{\"b\":9,\"c\":9,\"d\":9,\"e\":2,\"f\":2}\n",
        ),
        (
            json_args,
            "load(\"redeclared.yaml\") | .e = 9",
            None,
            "{\"b\":1,\"c\":1,\"d\":1,\"e\":9,\"f\":9}\n",
        ),
        // Sequence anchor & alias
        (json_args, "load(\"seq.yaml\") | .c[0] = 9", None, "{\"b\":[9,2],\"c\":[9,2]}\n"),
        (json_args, "load(\"seq.yaml\") | .b[0] = 9", None, "{\"b\":[9,2],\"c\":[9,2]}\n"),
        (json_args, "load(\"seq.yaml\") | .b += [3]", None, "{\"b\":[1,2,3],\"c\":[1,2,3]}\n"),
        (json_args, "load(\"seq.yaml\") | del(.c[0])", None, "{\"b\":[2],\"c\":[2]}\n"),
        (
            json_args,
            "load(\"seq.yaml\") | .c[0] |= . + 10",
            None,
            "{\"b\":[11,2],\"c\":[11,2]}\n",
        ),
        // Merge keys inside loaded doc (default & --yaml-fix-merge-anchor-to-spec)
        (
            json_args,
            "load(\"merge.yaml\") | .base.k = 9",
            None,
            "{\"base\":{\"k\":9},\"derived\":{\"k\":9}}\n",
        ),
        (
            json_args,
            "load(\"merge.yaml\") | .derived.k = 9",
            None,
            "{\"base\":{\"k\":9},\"derived\":{\"k\":9}}\n",
        ),
        (
            &["--yaml-fix-merge-anchor-to-spec=true", "-o=json", "-I0"],
            "load(\"merge.yaml\") | .derived.k = 9",
            None,
            "{\"base\":{\"k\":9},\"derived\":{\"k\":9}}\n",
        ),
        (
            json_args,
            "load(\"merge_multi.yaml\") | .d.k = 9",
            None,
            "{\"a\":{\"k\":1,\"x\":1},\"b\":{\"k\":9,\"y\":2},\"d\":{\"k\":1,\"y\":2,\"x\":1}}\n",
        ),
        (
            &["--yaml-fix-merge-anchor-to-spec=true", "-o=json", "-I0"],
            "load(\"merge_multi.yaml\") | .d.k = 9",
            None,
            "{\"a\":{\"k\":9,\"x\":1},\"b\":{\"k\":2,\"y\":2},\"d\":{\"k\":9,\"x\":1,\"y\":2}}\n",
        ),
        // Chained pipes, parentheses, dynamic filenames, union of loads, def wrapper, from_yaml
        (
            json_args,
            "load(\"map.yaml\") | .c.d = 2 | .b.d = 5",
            None,
            "{\"b\":{\"d\":5},\"c\":{\"d\":5}}\n",
        ),
        (json_args, "load(\"map.yaml\") | .b.d = 2 | .c.d", None, "2\n"),
        (json_args, "(load(\"map.yaml\")) | .c.d = 2", None, "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n"),
        (
            json_args,
            "(load(\"map.yaml\") | .c.d = 2) | .b.d = 5",
            None,
            "{\"b\":{\"d\":5},\"c\":{\"d\":5}}\n",
        ),
        (json_args, "(load(\"map.yaml\") | .c.d = 2) | .b", None, "{\"d\":2}\n"),
        (
            json_args,
            "(load(\"map.yaml\") // {}) | .c.d = 2",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
        (
            json_args,
            "(load(\"map.yaml\") | .c.d = 2), (load(\"map2.yaml\") | .c.k = 9)",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n{\"b\":{\"k\":9},\"c\":{\"k\":9}}\n",
        ),
        (
            json_args,
            "(load(\"map.yaml\"), load(\"map2.yaml\")) | .c.d = 2",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n{\"b\":{\"k\":1,\"d\":2},\"c\":{\"k\":1,\"d\":2}}\n",
        ),
        (
            json_args,
            "load(.path) | .c.d = 2",
            Some("path_holder.yaml"),
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
        (
            json_args,
            "load(\"m\" + \"ap.yaml\") | .c.d = 2",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
        (
            json_args,
            "\"b: &a 1\\nc: *a\\n\" | from_yaml | .b = 2",
            None,
            "{\"b\":2,\"c\":2}\n",
        ),
        (
            json_args,
            "\"b: &x {d: 1}\\nc: *x\\n\" | from_yaml | .c.d = 2",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
    ];

    for (args, filter, input, want) in cases {
        let got = run_yq(&dir, args, filter, *input, &[])?;
        assert_eq!(got, *want, "{args:?} {filter} over {input:?}");
    }
    Ok(())
}

#[test]
fn load_alias_identity_yaml_presentation_and_inplace_8281() -> Result<()> {
    let dir = setup()?;
    let cases: &[(&str, &str)] = &[
        ("load(\"scalar.yaml\") | .b = 2", "b: &a 2\nc: *a\n"),
        ("load(\"scalar.yaml\") | .c = 2", "b: &a 1\nc: 2\n"),
        ("load(\"scalar.yaml\") | .b = 2 | .c = 1", "b: &a 2\nc: 1\n"),
        ("load(\"map.yaml\") | .c.d = 2", "b: &x {d: 2}\nc: *x\n"),
        ("load(\"map.yaml\") | .b.d = 2", "b: &x {d: 2}\nc: *x\n"),
        (
            "load(\"map.yaml\") | .c.e = 3",
            "b: &x {d: 1, e: 3}\nc: *x\n",
        ),
        (
            "load(\"map.yaml\") | .c.d |= . + 10",
            "b: &x {d: 11}\nc: *x\n",
        ),
        (
            "load(\"map.yaml\") | .c |= (.d = 2)",
            "b: &x {d: 2}\nc: *x\n",
        ),
        (
            "load(\"map.yaml\") | .c = {\"d\": 9}",
            "b: &x {d: 1}\nc:\n  d: 9\n",
        ),
        (
            "load(\"map.yaml\") | .b = {\"d\": 9}",
            "b: &x {d: 9}\nc: *x\n",
        ),
        (
            "load(\"map.yaml\") | .c.d = 2 | .b.d = 5",
            "b: &x {d: 5}\nc: *x\n",
        ),
        ("load(\"map.yaml\") | .c.d = 2 | .b", "&x {d: 2}\n"),
        ("load(\"seq.yaml\") | .c[0] = 9", "b: &s [9, 2]\nc: *s\n"),
        (
            "load(\"merge.yaml\") | .derived.k = 9",
            "base: &m {k: 9}\nderived:\n  !!merge <<: *m\n",
        ),
    ];

    for (filter, want) in cases {
        let got = run_yq(&dir, &[], filter, None, &[])?;
        assert_eq!(got, *want, "{filter}");
        // Verify printed YAML reads back as the exact `-o=json` value.
        std::fs::write(dir.path().join("printed.yaml"), &got)?;
        let read_back = run_yq(&dir, &["-o=json", "-I0"], ".", Some("printed.yaml"), &[])?;
        let computed = run_yq(&dir, &["-o=json", "-I0"], filter, None, &[])?;
        assert_eq!(
            read_back, computed,
            "round-trip mismatch for {filter}: {got:?}"
        );
    }

    // In-place `-i` writes the same synced YAML.
    run_yq(
        &dir,
        &["-i"],
        "load(\"map.yaml\") | .c.d = 2",
        Some("target.yaml"),
        &[],
    )?;
    assert_eq!(
        std::fs::read_to_string(dir.path().join("target.yaml"))?,
        "b: &x {d: 2}\nc: *x\n"
    );

    // `--eval-all` (`ea`) preserves loaded alias identity too.
    assert_eq!(
        run_yq_ea(
            &dir,
            &["-o=json", "-I0"],
            "load(\"map.yaml\") | .c.d = 2",
            "scalar.yaml"
        )?,
        "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n"
    );
    Ok(())
}

#[test]
fn env_alias_identity_matches_yq_8281() -> Result<()> {
    let dir = setup()?;
    let json_args = &["-o=json", "-I0"];
    assert_eq!(
        run_yq(
            &dir,
            json_args,
            "env(V_8281) | .b = 2",
            None,
            &[("V_8281", "b: &a 1\nc: *a\n")],
        )?,
        "{\"b\":2,\"c\":2}\n"
    );
    assert_eq!(
        run_yq(
            &dir,
            json_args,
            "env(V_8281) | .c.d = 2",
            None,
            &[("V_8281", "b: &x {d: 1}\nc: *x\n")],
        )?,
        "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n"
    );
    Ok(())
}

#[test]
fn load_alias_identity_is_strictly_scoped_and_never_leaks_8281() -> Result<()> {
    let dir = setup()?;
    let json_args = &["-o=json", "-I0"];
    let cases: &[(&str, Option<&str>, &str)] = &[
        // Second load replaces or clears the first load's alias table.
        (
            "load(\"map.yaml\") | .c.d = 2 | load(\"map2.yaml\") | .b.k = 7",
            None,
            "{\"b\":{\"k\":7},\"c\":{\"k\":7}}\n",
        ),
        (
            "load(\"map.yaml\") | .c.d = 2 | load(\"noalias.yaml\") | .b.d = 9",
            None,
            "{\"b\":{\"d\":9},\"c\":{\"d\":1}}\n",
        ),
        (
            "load(\"map.yaml\") | .c.d = 2 | load(\"noalias.json\") | .b.d = 9",
            None,
            "{\"b\":{\"d\":9},\"c\":{\"d\":1}}\n",
        ),
        // Constructed object / array / merge / variable bind / multi-doc detach alias identity.
        (
            "load(\"map.yaml\") | {\"b\": {\"d\": 1}, \"c\": {\"d\": 1}} | .b.d = 9",
            None,
            "{\"b\":{\"d\":9},\"c\":{\"d\":1}}\n",
        ),
        (
            "[load(\"map.yaml\")] | .[0].c.d = 2",
            None,
            "[{\"b\":{\"d\":1},\"c\":{\"d\":2}}]\n",
        ),
        (
            "{\"a\": load(\"map.yaml\")} | .a.c.d = 2",
            None,
            "{\"a\":{\"b\":{\"d\":1},\"c\":{\"d\":2}}}\n",
        ),
        (
            "load(\"map.yaml\") as $d | $d | .c.d = 2",
            None,
            "{\"b\":{\"d\":1},\"c\":{\"d\":2}}\n",
        ),
        (
            "load(\"multi_doc_map.yaml\") | .[0].c.d = 2",
            None,
            "[{\"b\":{\"d\":1},\"c\":{\"d\":2}},{\"e\":{\"k\":2},\"f\":{\"k\":2}}]\n",
        ),
        (
            ". * load(\"map.yaml\") | .c.d = 2",
            Some("outer_shadow.yaml"),
            "{\"p\":9,\"x\":0,\"q\":9,\"b\":{\"d\":1},\"c\":{\"d\":2}}\n",
        ),
        // Outer document without aliases is never corrupted by load in RHS.
        (
            ".x = load(\"map.yaml\") | .b.d = 99",
            Some("outer_noalias.yaml"),
            "{\"b\":{\"d\":99},\"c\":{\"d\":1},\"x\":{\"b\":{\"d\":1},\"c\":{\"d\":1}}}\n",
        ),
        (
            ".x = (load(\"map.yaml\") | .c.d = 2) | .b.d = 99",
            Some("outer_noalias.yaml"),
            "{\"b\":{\"d\":99},\"c\":{\"d\":1},\"x\":{\"b\":{\"d\":2},\"c\":{\"d\":2}}}\n",
        ),
        // Outer document WITH aliases keeps its own alias identity after load in RHS.
        (
            ".x = load(\"scalar.yaml\") | .p = 99",
            Some("outer_shadow.yaml"),
            "{\"p\":99,\"x\":{\"b\":1,\"c\":1},\"q\":99}\n",
        ),
        (
            ".x = (load(\"map.yaml\") | .c.d = 2) | .p = 99",
            Some("outer_shadow.yaml"),
            "{\"p\":99,\"x\":{\"b\":{\"d\":2},\"c\":{\"d\":2}},\"q\":99}\n",
        ),
        // Assigning loaded doc into outer field detaches the loaded doc's aliases, as in yq.
        (
            ".x = load(\"map.yaml\") | .x.c.d = 2",
            Some("outer_shadow.yaml"),
            "{\"p\":9,\"x\":{\"b\":{\"d\":1},\"c\":{\"d\":2}},\"q\":9}\n",
        ),
        (
            ".x = load(\"scalar.yaml\") | .x.b = 2",
            Some("outer_shadow.yaml"),
            "{\"p\":9,\"x\":{\"b\":2,\"c\":1},\"q\":9}\n",
        ),
        // Non-YAML load_str does not interfere.
        (
            "load_str(\"scalar.yaml\")",
            None,
            "\"b: &a 1\\nc: *a\\n\"\n",
        ),
        // Plain outer-document aliases stay live across `//` (pure yq).
        (
            "(. // {}) | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":2}\n",
        ),
        (
            "((\"false\" | from_yaml) // .) | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":2}\n",
        ),
        (
            "(false // .) | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":2}\n",
        ),
        // No stale PENDING_LOADED leakage across //, comma, or compare (pure yq).
        (
            "((load(\"scalar.yaml\") | select(false)) // {\"b\": 10, \"c\": 10}) | .b = 2",
            None,
            "{\"b\":2,\"c\":10}\n",
        ),
        (
            "((load(\"scalar.yaml\") | select(false)), {\"b\": 10, \"c\": 10}) | .b = 2",
            None,
            "{\"b\":2,\"c\":10}\n",
        ),
        (
            "(load(\"scalar.yaml\") == 1) // {\"b\": 10, \"c\": 10} | .b = 2",
            None,
            "{\"b\":2,\"c\":10}\n",
        ),
        // Union of constructed object with outer or loaded aliased doc does not leak aliases.
        (
            "({\"b\": {\"d\": 1}, \"c\": {\"d\": 1}}, .) | .b.d = 9",
            Some("map.yaml"),
            "{\"b\":{\"d\":9},\"c\":{\"d\":1}}\n{\"b\":{\"d\":9},\"c\":{\"d\":9}}\n",
        ),
        (
            "load(\"map.yaml\") | ({\"b\": {\"d\": 1}, \"c\": {\"d\": 1}}, .) | .b.d = 9",
            None,
            "{\"b\":{\"d\":9},\"c\":{\"d\":1}}\n{\"b\":{\"d\":9},\"c\":{\"d\":9}}\n",
        ),
    ];

    for (filter, input, want) in cases {
        let got = run_yq(&dir, json_args, filter, *input, &[])?;
        assert_eq!(got, *want, "{filter} over {input:?}");
    }

    // jq-extension constructs (`if`, `def`, `try ... catch`) require `--jq-extensions` in yq mode.
    let jq_ext_json_args = &["--jq-extensions", "-o=json", "-I0"];
    let jq_ext_cases: &[(&str, Option<&str>, &str)] = &[
        (
            "(if true then . else {} end) | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":2}\n",
        ),
        (
            "(if false then . else {\"b\": 1, \"c\": 1} end) | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":1}\n",
        ),
        (
            "def touch: .x = 1; touch | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":2,\"x\":1}\n",
        ),
        (
            "def id: .; id | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":2}\n",
        ),
        (
            "def f: if false then . else {\"b\": 1, \"c\": 1} end; f | .b = 2",
            Some("scalar.yaml"),
            "{\"b\":2,\"c\":1}\n",
        ),
        (
            "def f: load(\"map.yaml\"); f | .c.d = 2",
            None,
            "{\"b\":{\"d\":2},\"c\":{\"d\":2}}\n",
        ),
        (
            "try (load(\"scalar.yaml\") | error(\"boom\")) catch {\"b\": 10, \"c\": 10} | .b = 2",
            None,
            "{\"b\":2,\"c\":10}\n",
        ),
        (
            "try (load(\"scalar.yaml\") | error({\"b\": 10, \"c\": 10})) catch . | .b = 2",
            None,
            "{\"b\":2,\"c\":10}\n",
        ),
        (
            "(if true then (load(\"scalar.yaml\") == 1) else load(\"map.yaml\") end) // {\"b\": 10, \"c\": 10} | .b = 2",
            None,
            "{\"b\":2,\"c\":10}\n",
        ),
    ];

    for (filter, input, want) in jq_ext_cases {
        let got = run_yq(&dir, jq_ext_json_args, filter, *input, &[])?;
        assert_eq!(got, *want, "--jq-extensions {filter} over {input:?}");
    }

    // Permitted divergence (ADR-0018): when `.x = load("scalar.yaml")` shadows outer `&a`,
    // succinctly prints `q: 9` (sound YAML) rather than yq's `q: *a` (which reads back as 1).
    let shadowed_yaml = run_yq(
        &dir,
        &[],
        ".x = load(\"scalar.yaml\")",
        Some("outer_shadow.yaml"),
        &[],
    )?;
    assert_eq!(shadowed_yaml, "p: &a 9\nx:\n  b: &a 1\n  c: *a\nq: 9\n");
    Ok(())
}
