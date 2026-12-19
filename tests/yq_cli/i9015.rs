//! #9015: owned-value lookups through nested (2-level and N-level) YAML `<<` merges and
//! default-mode `-o=json` merge expansion across `load(...)`, writes, `explode`, and reshapes.
//! Every expected output is live-verified against pinned `yq v4.53.3` (and `/usr/bin/jq 1.7.1`).

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

const NMERGE: &str =
    "base: &base\n  p: 1\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

const THREE: &str = "root: &root\n  w: 0\nbase: &base\n  <<: *root\n  p: 1\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

const THREE_QUOTED: &str = "root: &root\n  w: 0\nbase: &base\n  \"<<\": *root\n  p: 1\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

const FOUR: &str = "x0: &x0\n  k0: 0\nx1: &x1\n  <<: *x0\n  k1: 1\nx2: &x2\n  <<: *x1\n  k2: 2\nx3: &x3\n  <<: *x2\n  k3: 3\nd:\n  <<: *x3\n  z: 4\n";

const OVERRIDE: &str =
    "base: &base\n  p: 1\n  q: 2\nmid: &mid\n  <<: *base\n  q: 20\nd:\n  <<: *mid\n  p: 10\n";

/// A source member written after the source's own `<<` overrides the own key of the copy (#9015).
const SOURCE_MEMBER_OVERRIDES: &str = "a: &a {k: 3}\nb: &b {<<: *a, k: q}\nc: {k: s, <<: *b}\n";

const SEQ: &str = "b1: &b1\n  p: 1\n  q: 10\nb2: &b2\n  q: 20\n  s: 30\nmid: &mid\n  <<: [*b1, *b2]\n  r: 3\nd:\n  <<: *mid\n  t: 4\n";

const QUOTED: &str =
    "base: &base\n  p: 1\nmid: &mid\n  \"<<\": *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

const NUMKEY: &str =
    "base: &base\n  1: one\nmid: &mid\n  <<: *base\n  q: 2\nd:\n  <<: *mid\n  r: 3\n";

/// Run `succinctly yq` beside `nmerge.yaml` and `four.yaml`, optionally piping `stdin`.
fn run_yq_in_dir(args: &[&str], stdin_data: Option<&str>) -> Result<(String, i32)> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("nmerge.yaml"), NMERGE)?;
    std::fs::write(dir.path().join("four.yaml"), FOUR)?;
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_succinctly"));
    cmd.arg("yq")
        .args(args)
        .current_dir(dir.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    }
    let mut child = cmd.spawn()?;
    if let Some(input) = stdin_data {
        if let Some(mut pipe) = child.stdin.take() {
            pipe.write_all(input.as_bytes())?;
        }
    }
    let output = child.wait_with_output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn owned_lookup_through_nested_merge_reads_merged_key() -> Result<()> {
    for (filter, args, expected) in [
        (".base.p = 9 | .d.p", JSON, "9\n"),
        (".base.p = 9 | .d.p", &[][..], "9\n"),
        (".base.p = 9 | .d.q", JSON, "2\n"),
        (".base.p = 9 | .d.r", JSON, "3\n"),
        (".base.p = 9 | .d[\"p\"]", JSON, "9\n"),
        ("{\"a\": .} | .a.d.p", JSON, "1\n"),
        ("{\"a\": .} | .a.d.p", &[][..], "1\n"),
        ("[.] | .[0].d.p", JSON, "1\n"),
        (".d as $d | $d.p", JSON, "1\n"),
        (".d | .r = 99 | .p", JSON, "1\n"),
        (".d | .p = 99 | .p", JSON, "99\n"),
        (".d | del(.r) | .p", JSON, "1\n"),
        (".base.p = 9 | .d | select(.p == 9) | .r", JSON, "3\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, NMERGE, args)?,
            (expected.into(), 0),
            "filter={filter} args={args:?}"
        );
    }
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d[1]", NUMKEY, JSON)?,
        ("\"one\"\n".into(), 0)
    );
    Ok(())
}

#[test]
fn owned_nested_merge_keeps_inner_merge_key_when_printed_or_queried_with_has() -> Result<()> {
    for (filter, expected) in [
        (".base.p = 9 | .d", "{\"<<\":{\"p\":9},\"q\":2,\"r\":3}\n"),
        ("{\"a\": .} | .a.d", "{\"<<\":{\"p\":1},\"q\":2,\"r\":3}\n"),
        (".base.p = 9 | .d | has(\"p\")", "false\n"),
        (".base.p = 9 | .d | has(\"<<\")", "true\n"),
        (".base.p = 9 | .d | has(\"r\")", "true\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, NMERGE, JSON)?,
            (expected.into(), 0),
            "filter={filter}"
        );
    }
    Ok(())
}

#[test]
fn own_key_a_source_member_overrode_is_not_overridden_by_the_hoisted_merge() -> Result<()> {
    for (filter, expected) in [
        ("{\"x\": .c} | .x.k", "\"q\"\n"),
        ("to_entries | .[2].value.k", "\"q\"\n"),
        (".z = 1 | [.c.k]", "[\"q\"]\n"),
        (".c.k", "\"q\"\n"),
    ] {
        assert_eq!(
            run_yq_stdin(filter, SOURCE_MEMBER_OVERRIDES, JSON)?,
            (expected.into(), 0),
            "filter={filter}"
        );
    }
    Ok(())
}

#[test]
fn owned_nested_merge_precedence_sequences_multi_level_and_controls() -> Result<()> {
    assert_eq!(
        run_yq_stdin(".base.p = 9 | [.d.p, .d.q]", OVERRIDE, JSON)?,
        ("[10,20]\n".into(), 0)
    );
    // An own key written before the `<<` (`BEFORE_IN_D`, `BEFORE_IN_MID`) is deliberately not
    // asserted: yq lets the later `<<` override it (`9`, `1`, `9`), but a copy records no order, so
    // preferring the `<<` there turned `c: {k: s, <<: *b}`'s right `q` into `3`
    // (`own_key_a_source_member_overrode_is_not_overridden_by_the_hoisted_merge`). Owned by #7243.
    assert_eq!(
        run_yq_stdin(".b1.q = 9 | [.d.p, .d.q, .d.s, .d.r, .d.t]", SEQ, JSON)?,
        ("[1,20,30,3,4]\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin(".b1.q = 9 | [.d.p, .d.q, .d.s]", SEQ, SPEC_JSON)?,
        ("[1,9,30]\n".into(), 0)
    );
    // 3-level and 4-level chains
    assert_eq!(
        run_yq_stdin(".root.w = 9 | .d.w", THREE, JSON)?,
        ("9\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d.w", THREE, JSON)?,
        ("0\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d.k0", FOUR, JSON)?,
        ("0\n".into(), 0)
    );
    // Quoted `"<<"`, literal `{"<<": ...}`, and jq mode never follow `"<<"`.
    assert_eq!(
        run_yq_stdin("{\"a\": .} | .a.d.p", QUOTED, JSON)?,
        ("null\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("{\"a\": {\"<<\": {\"p\": 1}}} | .a.p", "null\n", JSON)?,
        ("null\n".into(), 0)
    );
    assert_eq!(
        run_jq_stdin(".a.p", "{\"a\":{\"<<\":{\"p\":1}}}", &["-c"])?,
        ("null\n".into(), 0)
    );
    Ok(())
}

#[test]
fn explode_and_load_nested_merges_match_yq_json() -> Result<()> {
    assert_eq!(
        run_yq_stdin("explode(.) | .d", NMERGE, JSON)?,
        ("{\"p\":1,\"q\":2,\"r\":3}\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("explode(.) | .d", THREE, JSON)?,
        ("{\"w\":0,\"p\":1,\"q\":2,\"r\":3}\n".into(), 0)
    );
    assert_eq!(
        run_yq_stdin("explode(.) | .d", FOUR, JSON)?,
        ("{\"k0\":0,\"k1\":1,\"k2\":2,\"k3\":3,\"z\":4}\n".into(), 0)
    );

    let expanded =
        "{\"base\":{\"p\":1},\"mid\":{\"p\":1,\"q\":2},\"d\":{\"p\":1,\"q\":2,\"r\":3}}\n";
    let written =
        "{\"base\":{\"p\":9},\"mid\":{\"p\":9,\"q\":2},\"d\":{\"p\":9,\"q\":2,\"r\":3}}\n";

    // Null-input `load(...)` followed by lookups, writes, explode, and filters.
    for (args, expected) in [
        (&["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | .d.p"][..], "1\n"),
        (&["-n", "load(\"nmerge.yaml\") | .d.p"][..], "1\n"),
        (&["-n", "-o=json", "-I=0", "load(\"four.yaml\") | .d.k0"][..], "0\n"),
        (&["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | .base.p += 8"][..], written),
        (
            &["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | del(.base)"][..],
            "{\"mid\":{\"p\":1,\"q\":2},\"d\":{\"p\":1,\"q\":2,\"r\":3}}\n",
        ),
        (
            &["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | explode(.) | .d"][..],
            "{\"p\":1,\"q\":2,\"r\":3}\n",
        ),
        (&["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | select(true)"][..], expanded),
        (
            &["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | .[]"][..],
            "{\"p\":1}\n{\"p\":1,\"q\":2}\n{\"p\":1,\"q\":2,\"r\":3}\n",
        ),
        (
            &["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | . style=\"flow\""][..],
            expanded,
        ),
        (
            &["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | .. style=\"\""][..],
            expanded,
        ),
        (
            &["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | .k = .d"][..],
            "{\"base\":{\"p\":1},\"mid\":{\"p\":1,\"q\":2},\"d\":{\"p\":1,\"q\":2,\"r\":3},\"k\":{\"p\":1,\"q\":2,\"r\":3}}\n",
        ),
        (
            &["-n", "-o=json", "-I=0", "load(\"n\" + \"merge.yaml\")"][..],
            expanded,
        ),
        (
            &["-n", "-o=json", "-I=0", "eval(\"load(\\\"nmerge.yaml\\\")\")"][..],
            expanded,
        ),
        (
            &["-n", "-o=json", "-I=0", "load(\"nmerge.yaml\") | to_entries"][..],
            "[{\"key\":\"base\",\"value\":{\"p\":1}},{\"key\":\"mid\",\"value\":{\"p\":1,\"q\":2}},{\"key\":\"d\",\"value\":{\"<<\":{\"p\":1},\"q\":2,\"r\":3}}]\n",
        ),
    ] {
        assert_eq!(
            run_yq_in_dir(args, None)?,
            (expected.into(), 0),
            "args={args:?}"
        );
    }

    // Dynamic `load(...)` and comma branch with an input document.
    assert_eq!(
        run_yq_in_dir(&["-o=json", "-I=0", "load(.f)"], Some("f: nmerge.yaml\n"))?,
        (expanded.into(), 0)
    );
    assert_eq!(
        run_yq_in_dir(
            &["-o=json", "-I=0", ".f as $f | load($f)"],
            Some("f: nmerge.yaml\n"),
        )?,
        (expanded.into(), 0)
    );
    assert_eq!(
        run_yq_in_dir(
            &["-o=json", "-I=0", "load(\"nmerge.yaml\"), ."],
            Some("x: 1\n"),
        )?,
        (format!("{expanded}{{\"x\":1}}\n"), 0)
    );
    Ok(())
}

#[test]
fn opposite_direction_and_copying_reshapes_keep_inner_merge_key_in_json() -> Result<()> {
    let kept =
        "{\"base\":{\"p\":1},\"mid\":{\"p\":1,\"q\":2},\"d\":{\"<<\":{\"p\":1},\"q\":2,\"r\":3}}";
    // When the input document itself holds a nested merge key:
    assert_eq!(
        run_yq_in_dir(&["-o=json", "-I=0", ".x = load(\"nmerge.yaml\")"], Some(NMERGE))?,
        (
            format!(
                "{{\"base\":{{\"p\":1}},\"mid\":{{\"p\":1,\"q\":2}},\"d\":{{\"p\":1,\"q\":2,\"r\":3}},\"x\":{kept}}}\n"
            ),
            0
        )
    );
    assert_eq!(
        run_yq_in_dir(
            &["-o=json", "-I=0", ". * load(\"nmerge.yaml\")"],
            Some(NMERGE)
        )?,
        (format!("{kept}\n"), 0)
    );
    assert_eq!(
        run_yq_in_dir(
            &["-o=json", "-I=0", ". + load(\"nmerge.yaml\")"],
            Some(NMERGE)
        )?,
        (format!("{kept}\n"), 0)
    );

    // Direct reshapes and constructions on `NMERGE` in `-o=json`:
    let kept_nl = format!("{kept}\n");
    let wrapped_obj = format!("{{\"a\":{kept}}}\n");
    let wrapped_arr = format!("[{kept}]\n");
    for (filter, expected) in [
        (
            "to_entries",
            "[{\"key\":\"base\",\"value\":{\"p\":1}},{\"key\":\"mid\",\"value\":{\"p\":1,\"q\":2}},{\"key\":\"d\",\"value\":{\"<<\":{\"p\":1},\"q\":2,\"r\":3}}]\n",
        ),
        (
            "pick([\"mid\", \"d\"])",
            "{\"mid\":{\"p\":1,\"q\":2},\"d\":{\"<<\":{\"p\":1},\"q\":2,\"r\":3}}\n",
        ),
        (
            "omit([\"base\"])",
            "{\"mid\":{\"p\":1,\"q\":2},\"d\":{\"<<\":{\"p\":1},\"q\":2,\"r\":3}}\n",
        ),
        (". * {}", kept_nl.as_str()),
        (". + {}", kept_nl.as_str()),
        ("{\"a\": .}", wrapped_obj.as_str()),
        ("[.]", wrapped_arr.as_str()),
        (
            ".k = .d",
            "{\"base\":{\"p\":1},\"mid\":{\"p\":1,\"q\":2},\"d\":{\"p\":1,\"q\":2,\"r\":3},\"k\":{\"p\":1,\"q\":2,\"r\":3}}\n",
        ),
        (
            ".[]",
            "{\"p\":1}\n{\"p\":1,\"q\":2}\n{\"p\":1,\"q\":2,\"r\":3}\n",
        ),
    ] {
        assert_eq!(
            run_yq_stdin(filter, NMERGE, JSON)?,
            (expected.into(), 0),
            "filter={filter}"
        );
    }
    Ok(())
}

#[test]
fn review_regressions_probes_comma_writes_shared_nodes_eval_and_quoted_merge_sources() -> Result<()>
{
    // Blocker 1: internal probes (`eval_alias_remainder`) must not explode nested `<<` in place.
    assert_eq!(
        run_yq_stdin("[.base.p = 9 | .[]]", NMERGE, JSON)?,
        (
            "[{\"p\":9},{\"p\":9,\"q\":2},{\"<<\":{\"p\":9},\"q\":2,\"r\":3}]\n".into(),
            0
        )
    );
    assert_eq!(
        run_yq_stdin("[.base.p = 9 | (.mid, .d)]", NMERGE, JSON)?,
        (
            "[{\"p\":9,\"q\":2},{\"<<\":{\"p\":9},\"q\":2,\"r\":3}]\n".into(),
            0
        )
    );
    assert_eq!(
        run_yq_stdin("(.[] as $x | .k = 1 | $x)", NMERGE, JSON)?,
        (
            "{\"p\":1}\n{\"p\":1,\"q\":2}\n{\"<<\":{\"p\":1},\"q\":2,\"r\":3}\n".into(),
            0
        )
    );

    // Blocker 2: non-load comma branch writes must not be dropped on non-aliased documents.
    assert_eq!(
        run_yq_in_dir(
            &[
                "-o=json",
                "-I=0",
                "(.f = \"nmerge.yaml\"), (load(.f) | .d.p)"
            ],
            Some("f: nonexistent.yaml\n"),
        )?,
        ("{\"f\":\"nmerge.yaml\"}\n1\n".into(), 0)
    );
    assert_eq!(
        run_yq_in_dir(
            &[
                "-o=json",
                "-I=0",
                "(.x = 1), (load(\"nmerge.yaml\") | .d.p), ."
            ],
            Some("x: 0\n"),
        )?,
        ("{\"x\":1}\n1\n{\"x\":1}\n".into(), 0)
    );

    // Blocker 3: redirected `load(...)` must install `evaluate_yaml_cursor`'s shared-node scopes.
    assert_eq!(
        run_yq_in_dir(
            &[
                "-n",
                "-o=json",
                "-I=0",
                "load(\"nmerge.yaml\") | map_values(.p += 1)"
            ],
            None,
        )?,
        (
            "{\"base\":{\"p\":4},\"mid\":{\"p\":4,\"q\":2},\"d\":{\"p\":4,\"q\":2,\"r\":3}}\n"
                .into(),
            0
        )
    );

    // Blocker 4: `as` wrapping `eval("load(...)")` keeps bound variables; `load(...) | eval("filename")`
    // preserves the loaded file name.
    assert_eq!(
        run_yq_in_dir(
            &[
                "-n",
                "-o=json",
                "-I=0",
                "9 as $v | eval(\"load(\\\"nmerge.yaml\\\") | .base.p = $v\")"
            ],
            None,
        )?,
        (
            "{\"base\":{\"p\":9},\"mid\":{\"p\":9,\"q\":2},\"d\":{\"p\":9,\"q\":2,\"r\":3}}\n"
                .into(),
            0
        )
    );
    assert_eq!(
        run_yq_in_dir(
            &[
                "-o=json",
                "-I=0",
                "load(\"nmerge.yaml\") | eval(\"filename\")"
            ],
            Some("x: 1\n"),
        )?,
        ("\"nmerge.yaml\"\n".into(), 0)
    );

    // Blocker 5: 3-level merge where an intermediate anchor holds a quoted `"<<"` key expands in JSON.
    assert_eq!(
        run_yq_stdin(".root.w = 9", THREE_QUOTED, JSON)?,
        (
            "{\"root\":{\"w\":9},\"base\":{\"w\":9,\"p\":1},\"mid\":{\"w\":9,\"p\":1,\"q\":2},\"d\":{\"w\":9,\"p\":1,\"q\":2,\"r\":3}}\n"
                .into(),
            0
        )
    );
    Ok(())
}
