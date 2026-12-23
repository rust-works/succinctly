//! #8766: a write or reshape after a navigation over a mapping that merges a source which itself
//! merges (`base -> mid -> a[0]`) still writes every merged member in YAML output so the output
//! reads back whole, without splicing literal, computed, replaced, quoted, or inline `"<<"` keys.
//! Rule 4(a) in `docs/compliance/yq/limitations.md`. `-o=json` still lists the source's `<<` as
//! pinned `yq v4.53.3` does.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin, run_yq_file, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC: &[&str] = &["--yaml-fix-merge-anchor-to-spec"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

/// Issue #8766 repro (`m1.yaml`): `base -> mid -> a[0]`.
const CHAIN: &str =
    "base: &base {p: 1, q: 2}\nmid: &mid\n  <<: *base\n  r: 3\na:\n  - <<: *mid\n    z: 3\n";

/// Three-level nested merge: `root -> base -> mid -> a[0]`.
const THREE_LEVEL: &str = "root: &root {w: 0}\nbase: &base\n  <<: *root\n  p: 1\n  q: 2\nmid: &mid\n  <<: *base\n  r: 3\na:\n  - <<: *mid\n    z: 3\n";

/// Four-level nested merge: `x0 -> x1 -> x2 -> x3 -> a[0]` (both `a[0]` and `a[0]["<<"]` carry a
/// copied source `<<` entry, exercising bottom-up splicing).
const FOUR_LEVEL: &str = "x0: &x0 {k0: 0}\nx1: &x1\n  <<: *x0\n  k1: 1\nx2: &x2\n  <<: *x1\n  k2: 2\nx3: &x3\n  <<: *x2\n  k3: 3\na:\n  - <<: *x3\n    z: 3\n";

/// Sequence merge inside a merged source: earlier-listed `*b1` wins `q: 2` over `*b2`'s `q: 20`.
const SEQ_MERGE: &str = "b1: &b1 {p: 1, q: 2}\nb2: &b2 {q: 20, s: 4}\nmid: &mid\n  <<: [*b1, *b2]\n  r: 3\na:\n  - <<: *mid\n    z: 3\n";

/// Local overrides in both `mid` (`q: 20`) and `a[0]` (`p: 10`) survive splicing.
const OVERRIDE: &str = "base: &base {p: 1, q: 2}\nmid: &mid\n  <<: *base\n  q: 20\n  r: 3\na:\n  - <<: *mid\n    p: 10\n    z: 3\n";

fn yq(input: &str, filter: &str, args: &[&str]) -> Result<String> {
    let (out, code) = run_yq_stdin(filter, input, args)?;
    assert_eq!(code, 0, "{filter} {args:?}: {out}");
    Ok(out)
}

#[test]
fn nav_then_write_or_reshape_reads_back_whole_8766() -> Result<()> {
    let updated = r#"{"p":1,"q":2,"r":3,"z":9}"#;
    let deleted = r#"{"p":1,"q":2,"r":3}"#;
    let unchanged = r#"{"p":1,"q":2,"r":3,"z":3}"#;
    let picked = r#"{"z":3}"#;
    let with_k_after = r#"{"p":1,"q":2,"r":3,"z":3,"k":4}"#;
    let with_k_before = r#"{"k":4,"p":1,"q":2,"r":3,"z":3}"#;
    let updated_list = format!("[{updated}]");
    let updated_obj = format!(r#"{{"x":{updated}}}"#);
    let updated_p = r#"{"q":2,"r":3,"z":3,"p":99}"#;

    let cases: [(&str, &str); 26] = [
        (".a[0] | .z = 9", updated),
        (".a[0] | .z |= 9", updated),
        (".a[0] | del(.z)", deleted),
        (".a[0] | sort_keys(.)", unchanged),
        // #6547: a merge key is not the text `<<`, so a string does not pick it, as in yq.
        (r#"(.a[0] | map_values(.)) | pick(["z", "<<"])"#, picked),
        (".a[0] | pick(keys)", unchanged),
        (".a[0] | with(.z; . = 9)", updated),
        (r#".a[0] | omit(["z"])"#, deleted),
        (".a[0] | map_values(.)", unchanged),
        (r#".a[0] | .["<<"] |= ."#, unchanged),
        (r#".a[0] | (.["<<"] | .) |= ."#, unchanged),
        (".a[0] | .[] |= .", unchanged),
        (r#".a[0] + {"k": 4}"#, with_k_after),
        (r#"{"k": 4} + .a[0]"#, with_k_before),
        (r#".a[0] * {"k": 4}"#, with_k_after),
        (r#"{"k": 4} * .a[0]"#, with_k_before),
        (r#"{"<<": "lit"} * .a[0]"#, unchanged),
        (".a[] | .z = 9", updated),
        (".a | map(.z = 9)", &updated_list),
        ("[.a[0]] | .[0].z = 9", &updated_list),
        (r#"{"x": .a[0]} | .x.z = 9"#, &updated_obj),
        ("(.a[0]) as $x | $x | .z = 9", updated),
        (".a[0] | .p = 99", updated_p),
        ("(.a[0] | .z = 9) | select(.z == 9)", updated),
        ("[.a[0] | .z = 9] | .[0]", updated),
        ("(.a[0] | .z = 9) | . // {}", updated),
    ];

    for (filter, want_readback) in cases {
        for args in [&[][..], &["-P"][..]] {
            let out = yq(CHAIN, filter, args)?;
            assert!(!out.contains("<<"), "{filter} {args:?} leaked `<<`:\n{out}");
            let back = yq(&out, ".", JSON)?;
            assert_eq!(
                back.trim_end(),
                want_readback,
                "{filter} {args:?} read-back mismatch:\n{out}"
            );
        }
    }

    // `try .` requires `--jq-extensions` in yq mode and also crosses `eval_on_owned`.
    for args in [&["--jq-extensions"][..], &["--jq-extensions", "-P"][..]] {
        let out = yq(CHAIN, "(.a[0] | .z = 9) | try .", args)?;
        assert!(!out.contains("<<"), "try . {args:?} leaked `<<`:\n{out}");
        assert_eq!(yq(&out, ".", JSON)?.trim_end(), updated);
    }

    // `del(.["<<"])` removes the merge, and everything it brought in with it, as yq does (#9321).
    for args in [&[][..], &["-P"][..]] {
        let out = yq(CHAIN, r#".a[0] | del(.["<<"])"#, args)?;
        assert!(!out.contains("<<"), "del(<<) {args:?}: {out}");
        assert_eq!(yq(&out, ".", JSON)?.trim_end(), r#"{"z":3}"#);
    }

    // `pick(["p", "z"])` and `pick(["z", "<<"])` match pinned yq v4.53.3 (`{"z":3}`): plain
    // `<<: *mid` is tagged `!!merge`, not `!!str`, so `"<<"` does not match it (#8262).
    assert_eq!(
        yq(CHAIN, r#".a[0] | pick(["p", "z"])"#, JSON)?.trim_end(),
        r#"{"z":3}"#
    );
    assert_eq!(
        yq(CHAIN, r#".a[0] | pick(["z", "<<"])"#, JSON)?.trim_end(),
        r#"{"z":3}"#
    );
    Ok(())
}

#[test]
fn json_output_still_matches_pinned_yq_8766() -> Result<()> {
    // Captured live from pinned yq v4.53.3 `-o=json -I=0`.
    let cases = [
        (".a[0] | .z = 9", r#"{"<<":{"p":1,"q":2},"r":3,"z":9}"#),
        (".a[0] | .z |= 9", r#"{"<<":{"p":1,"q":2},"r":3,"z":9}"#),
        (".a[0] | del(.z)", r#"{"<<":{"p":1,"q":2},"r":3}"#),
        (
            ".a[0] | sort_keys(.)",
            r#"{"<<":{"p":1,"q":2},"r":3,"z":3}"#,
        ),
        (
            ".a[0] | with(.z; . = 9)",
            r#"{"<<":{"p":1,"q":2},"r":3,"z":9}"#,
        ),
        (r#".a[0] | omit(["z"])"#, r#"{"<<":{"p":1,"q":2},"r":3}"#),
        (
            ".a[0] | map_values(.)",
            r#"{"<<":{"p":1,"q":2},"r":3,"z":3}"#,
        ),
        (".a | map(.z = 9)", r#"[{"<<":{"p":1,"q":2},"r":3,"z":9}]"#),
        (".a[] | .z = 9", r#"{"<<":{"p":1,"q":2},"r":3,"z":9}"#),
        (
            "(.a[0]) as $x | $x | .z = 9",
            r#"{"<<":{"p":1,"q":2},"r":3,"z":9}"#,
        ),
    ];
    for (filter, want) in cases {
        let out = yq(CHAIN, filter, JSON)?;
        assert_eq!(out.trim_end(), want, "{filter}");
    }

    // Under `--yaml-fix-merge-anchor-to-spec`, merges resolve transitively in both YAML and JSON.
    let spec_yaml = yq(CHAIN, ".a[0] | .z = 9", SPEC)?;
    assert!(!spec_yaml.contains("<<"), "{spec_yaml}");
    assert_eq!(
        yq(&spec_yaml, ".", JSON)?.trim_end(),
        r#"{"p":1,"q":2,"r":3,"z":9}"#
    );
    assert_eq!(
        yq(CHAIN, ".a[0] | .z = 9", SPEC_JSON)?.trim_end(),
        r#"{"p":1,"q":2,"r":3,"z":9}"#
    );
    Ok(())
}

#[test]
fn literal_replaced_quoted_and_inline_merge_keys_are_not_spliced_8766() -> Result<()> {
    // Filter-built literal `"<<"` keys stay quoted string keys (never spliced).
    for args in [&[][..], &["-P"][..]] {
        assert_eq!(
            yq(CHAIN, r#".a[0] | {"<<": .z}"#, args)?,
            "\"<<\": 3\n",
            "{args:?}"
        );
        assert_eq!(
            yq(CHAIN, r#"{"<<": {"p": 1}}"#, args)?,
            "\"<<\":\n  p: 1\n",
            "{args:?}"
        );
    }

    // Explicitly replacing or deep-merging `"<<"` with a literal mapping clears the copied-merge
    // mark so filter-written members are never spliced into top-level keys, even when the written
    // literal equals the existing `{"p": 1, "q": 2}` value.
    let replaced_single = "\"<<\":\n  n: 1\nr: 3\nz: 3\n";
    let replaced_equal = "\"<<\":\n  p: 1\n  q: 2\nr: 3\nz: 3\n";
    let replaced_all = "\"<<\":\n  n: 1\nr:\n  n: 1\nz:\n  n: 1\n";
    let replaced_all_equal = "\"<<\":\n  p: 1\n  q: 2\nr:\n  p: 1\n  q: 2\nz:\n  p: 1\n  q: 2\n";
    for (filter, want) in [
        (r#".a[0] | .["<<"] = 9"#, "\"<<\": 9\nr: 3\nz: 3\n"),
        (r#".a[0] | .["<<"] = {"n": 1}"#, replaced_single),
        (r#".a[0] | .["<<"] |= {"n": 1}"#, replaced_single),
        (r#".a[0] | .["<<"] = {"p": 1, "q": 2}"#, replaced_equal),
        (r#".a[0] | .["<<"] |= {"p": 1, "q": 2}"#, replaced_equal),
        (
            r#".a[0] | (.["<<"] | .) |= {"p": 1, "q": 2}"#,
            replaced_equal,
        ),
        (r#".a[0] | .["<<"] += {}"#, replaced_equal),
        (r#".a[0] | (.["<<"] | .) = {"n": 1}"#, replaced_single),
        (r#".a[0] | (.["<<"] | .) |= {"n": 1}"#, replaced_single),
        (
            r#".a[0] | with(.["<<"] | .; . = {"n": 1})"#,
            replaced_single,
        ),
        (r#".a[0] | setpath(["<<"]; {"n": 1})"#, replaced_single),
        (r#".a[0] | .[] = {"n": 1}"#, replaced_all),
        (r#".a[0] | .[] |= {"n": 1}"#, replaced_all),
        (r#".a[0] | with(.[]; . = {"n": 1})"#, replaced_all),
        (r#".a[0] | map_values({"n": 1})"#, replaced_all),
        (
            r#".a[0] | map_values({"p": 1, "q": 2})"#,
            replaced_all_equal,
        ),
        (
            r#".a[0] | omit(["z"]) | map_values({"n": 1})"#,
            "\"<<\":\n  n: 1\nr:\n  n: 1\n",
        ),
        (
            r#".a[0] | sort_keys(.) | map_values({"n": 1})"#,
            replaced_all,
        ),
        (r#".a[0] + {"<<": {"n": 1}}"#, replaced_single),
        (r#".a[0] * {"<<": 9}"#, "\"<<\": 9\nr: 3\nz: 3\n"),
        (
            r#"{"<<": {"x": 1}} * .a[0]"#,
            "\"<<\":\n  x: 1\n  p: 1\n  q: 2\nr: 3\nz: 3\n",
        ),
        (
            r#".a[0] * {"<<": {"x": 1}}"#,
            "\"<<\":\n  p: 1\n  q: 2\n  x: 1\nr: 3\nz: 3\n",
        ),
        (
            r#".a[0] *n {"<<": {"x": 1}}"#,
            "\"<<\":\n  p: 1\n  q: 2\n  x: 1\nr: 3\nz: 3\n",
        ),
    ] {
        for args in [&[][..], &["-P"][..]] {
            let out = yq(CHAIN, filter, args)?;
            assert_eq!(out, want, "{filter} {args:?}");
        }
    }

    // A quoted `"<<": *base` inside a merge source is an ordinary string key (#8740), not a
    // merge key, so a write after navigation must not splice it into `p: 1, q: 2`.
    let quoted_in_source =
        "base: &base {p: 1, q: 2}\nmid: &mid\n  \"<<\": *base\n  r: 3\na:\n  - <<: *mid\n    z: 3\n";
    for (args, want) in [
        (&[][..], "\"<<\": {p: 1, q: 2}\nr: 3\nz: 9\n"),
        (&["-P"][..], "\"<<\":\n  p: 1\n  q: 2\nr: 3\nz: 9\n"),
    ] {
        let out = yq(quoted_in_source, ".a[0] | .z = 9", args)?;
        assert_eq!(out, want, "quoted source key {args:?}");
    }

    // An inline `<<: {p: 1}` (no alias) inside a merge source merges nothing and is not spliced.
    let inline_in_source = "mid: &mid\n  <<:\n    p: 1\n  r: 2\na:\n  - <<: *mid\n    z: 3\n";
    for args in [&[][..], &["-P"][..]] {
        let out = yq(inline_in_source, ".a[0] | .z = 9", args)?;
        assert_eq!(
            out, "\"<<\":\n  p: 1\nr: 2\nz: 9\n",
            "inline source << was spliced {args:?}"
        );
    }
    Ok(())
}

#[test]
fn multi_level_sequence_override_and_surviving_anchor_8766() -> Result<()> {
    for (label, doc, want_readback) in [
        (
            "three-level",
            THREE_LEVEL,
            r#"{"w":0,"p":1,"q":2,"r":3,"z":9}"#,
        ),
        (
            "four-level",
            FOUR_LEVEL,
            r#"{"k0":0,"k1":1,"k2":2,"k3":3,"z":9}"#,
        ),
        (
            "sequence-merge",
            SEQ_MERGE,
            r#"{"q":2,"s":4,"p":1,"r":3,"z":9}"#,
        ),
        ("override", OVERRIDE, r#"{"q":20,"r":3,"p":10,"z":9}"#),
    ] {
        for args in [&[][..], &["-P"][..]] {
            let out = yq(doc, ".a[0] | .z = 9", args)?;
            assert!(!out.contains("<<"), "{label} {args:?}: {out}");
            let back = yq(&out, ".", JSON)?;
            assert_eq!(back.trim_end(), want_readback, "{label} {args:?}: {out}");
        }
    }

    // Surviving anchor in the output still keeps `<<: *base` instead of over-splicing.
    assert_eq!(
        yq(CHAIN, "[.base, .a[0]]", &[])?,
        "- &base {p: 1, q: 2}\n- <<: *base\n  r: 3\n  z: 3\n"
    );
    Ok(())
}

#[test]
fn eval_all_in_place_and_jq_control_8766() -> Result<()> {
    // `--eval-all` / `ea`.
    for ea_flag in ["--eval-all", "ea"] {
        let out = yq(CHAIN, "select(fi == 0) | .a[0] | .z = 9", &[ea_flag])?;
        assert!(!out.contains("<<"), "{ea_flag}: {out}");
        assert_eq!(
            yq(&out, ".", JSON)?.trim_end(),
            r#"{"p":1,"q":2,"r":3,"z":9}"#,
            "{ea_flag}: {out}"
        );
    }

    // In-place `-i`.
    let mut tmp = NamedTempFile::new()?;
    tmp.write_all(CHAIN.as_bytes())?;
    tmp.flush()?;
    let path = tmp.path().to_str().expect("utf-8 temp path");
    let (stdout, code) = run_yq_file(".a[0] | .z = 9", path, &["-i"])?;
    assert_eq!((stdout.as_str(), code), ("", 0));
    let written = std::fs::read_to_string(tmp.path())?;
    assert!(!written.contains("<<"), "-i wrote `<<`:\n{written}");
    assert_eq!(
        yq(&written, ".", JSON)?.trim_end(),
        r#"{"p":1,"q":2,"r":3,"z":9}"#
    );

    // `jq` mode control (verified against pinned jq 1.7.1): `"<<"` is an ordinary JSON key.
    let (jq_out, jq_code) = run_jq_stdin(
        ".a[0] | .z = 9",
        r#"{"a":[{"<<":{"p":1,"q":2},"r":3,"z":3}]}"#,
        &["-c"],
    )?;
    assert_eq!(
        (jq_out.trim_end(), jq_code),
        (r#"{"<<":{"p":1,"q":2},"r":3,"z":9}"#, 0)
    );
    Ok(())
}
