//! #8503: `yq -i` preserves `<<: *anchor` merges (including nested merges through folded anchors,
//! multi-source flow and block sequences, flow mappings, in-sequence anchors, and local overrides),
//! and `yq -i 'del(.base)'` expands only merges referencing the deleted anchor cleanly without
//! leaving bare `<<: {...}` entries while keeping surviving merges folded.
//!
//! Every yq-matching expected output below was captured live from the pinned `yq` v4.53.3 binary.

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I=0"];
const SPEC_JSON: &[&str] = &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I=0"];

const M1: &str = "\
base: &base {p: 1, q: 2}
mid: &mid
  <<: *base
  r: 3
b2: &b2 {s: 4}
a:
  - <<: *mid
    z: 3
  - <<: [*base, *b2]
    z: 4
  - {<<: *base, z: 5}
  - <<:
      - *b2
      - *mid
    z: 6
  - &in {w: 1}
  - <<: *in
    z: 7
  - <<: [*in, *base]
    z: 8
  - <<: *base
    p: 99
";

const M1_Z9_YAML: &str = "\
base: &base {p: 1, q: 2}
mid: &mid
  !!merge <<: *base
  r: 3
b2: &b2 {s: 4}
a:
  - !!merge <<: *mid
    z: 9
  - !!merge <<: [*base, *b2]
    z: 4
  - {!!merge <<: *base, z: 5}
  - !!merge <<:
      - *b2
      - *mid
    z: 6
  - &in {w: 1}
  - !!merge <<: *in
    z: 7
  - !!merge <<: [*in, *base]
    z: 8
  - !!merge <<: *base
    p: 99
";

const M1_PRETTY_YAML: &str = "\
base: &base
  p: 1
  q: 2
mid: &mid
  !!merge <<: *base
  r: 3
b2: &b2
  s: 4
a:
  - !!merge <<: *mid
    z: 3
  - !!merge <<:
      - *base
      - *b2
    z: 4
  - !!merge <<: *base
    z: 5
  - !!merge <<:
      - *b2
      - *mid
    z: 6
  - &in
    w: 1
  - !!merge <<: *in
    z: 7
  - !!merge <<:
      - *in
      - *base
    z: 8
  - !!merge <<: *base
    p: 99
";

const M1_DEL_BASE_YAML: &str = "\
mid: &mid
  p: 1
  q: 2
  r: 3
b2: &b2 {s: 4}
a:
  - !!merge <<: *mid
    z: 3
  - s: 4
    p: 1
    q: 2
    z: 4
  - {p: 1, q: 2, z: 5}
  - !!merge <<:
      - *b2
      - *mid
    z: 6
  - &in {w: 1}
  - !!merge <<: *in
    z: 7
  - p: 1
    q: 2
    w: 1
    z: 8
  - q: 2
    p: 99
";

const M1_DEL_BASE_JSON: &str = "\
{\"mid\":{\"p\":1,\"q\":2,\"r\":3},\"b2\":{\"s\":4},\"a\":[{\"p\":1,\"q\":2,\"r\":3,\"z\":3},\
{\"s\":4,\"p\":1,\"q\":2,\"z\":4},{\"p\":1,\"q\":2,\"z\":5},\
{\"p\":1,\"q\":2,\"r\":3,\"s\":4,\"z\":6},{\"w\":1},{\"w\":1,\"z\":7},\
{\"p\":1,\"q\":2,\"w\":1,\"z\":8},{\"q\":2,\"p\":99}]}\n";

const M1_Z9_SPEC_JSON: &str = "\
{\"base\":{\"p\":1,\"q\":2},\"mid\":{\"p\":1,\"q\":2,\"r\":3},\"b2\":{\"s\":4},\
\"a\":[{\"p\":1,\"q\":2,\"r\":3,\"z\":9},{\"p\":1,\"q\":2,\"s\":4,\"z\":4},\
{\"p\":1,\"q\":2,\"z\":5},{\"s\":4,\"p\":1,\"q\":2,\"r\":3,\"z\":6},{\"w\":1},\
{\"w\":1,\"z\":7},{\"w\":1,\"p\":1,\"q\":2,\"z\":8},{\"q\":2,\"p\":99}]}\n";

/// Exact `#8503` reproduction: both stdout and `-i` preserve every merge in `m1.yaml` (single
/// anchor, nested merge through folded `&mid`, flow and block sequences, flow mapping, in-sequence
/// `&in`, and local override `p: 99`), matching `yq` v4.53.3 byte-for-byte.
#[test]
fn test_inplace_and_stdout_preserve_all_merges_on_m1_8503() -> Result<()> {
    let (stdout, code) = run_yq_stdin(".a[0].z = 9", M1, &[])?;
    assert_eq!((stdout.as_str(), code), (M1_Z9_YAML, 0));

    let (pretty, pretty_code) = run_yq_stdin(".", M1, &["-P"])?;
    assert_eq!((pretty.as_str(), pretty_code), (M1_PRETTY_YAML, 0));

    let (spec_yaml, spec_code) =
        run_yq_stdin(".a[0].z = 9", M1, &["--yaml-fix-merge-anchor-to-spec"])?;
    assert_eq!((spec_yaml.as_str(), spec_code), (M1_Z9_YAML, 0));

    let file = NamedTempFile::new()?;
    std::fs::write(file.path(), M1)?;
    let path = file.path().to_str().expect("temp path is utf-8");

    let (out, code) = run_yq_file(".a[0].z = 9", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    assert_eq!(std::fs::read_to_string(file.path())?, M1_Z9_YAML);

    // Read-back matches live `yq --yaml-fix-merge-anchor-to-spec -o=json -I=0 '.a[0].z = 9'`.
    let (back_spec_json, back_spec_code) = run_yq_file(".", path, SPEC_JSON)?;
    assert_eq!(
        (back_spec_json.as_str(), back_spec_code),
        (M1_Z9_SPEC_JSON, 0)
    );

    // Default-mode read-back agrees with direct evaluation and traverses nested merges cleanly.
    let (direct_json, direct_code) = run_yq_stdin(".a[0].z = 9", M1, JSON)?;
    let (back_json, back_code) = run_yq_file(".", path, JSON)?;
    assert_eq!(
        (back_json.as_str(), back_code),
        (direct_json.as_str(), direct_code)
    );

    for (filter, want) in [
        (".a[0] | [.p, .q, .r, .z]", "[1,2,3,9]\n"),
        (".a[3] | [.p, .q, .r, .s, .z]", "[1,2,3,4,6]\n"),
    ] {
        let (vals, vals_code) = run_yq_file(filter, path, JSON)?;
        assert_eq!((vals.as_str(), vals_code), (want, 0), "{filter}");
    }
    Ok(())
}

/// Under ADR-0018 rule 4(a), `del(.base)` (stdout and `-i`) never leaves dangling `*base` or bare
/// `<<: {...}` entries: merges referencing deleted `&base` expand cleanly while surviving merges
/// (`*mid`, `*b2`, `*in`) stay folded, and the rewritten file reads back to the exact same JSON
/// value as `yq -o=json -I=0 'del(.base)' m1.yaml`.
#[test]
fn test_inplace_del_base_expands_dangling_and_keeps_surviving_merges_8503() -> Result<()> {
    let (stdout, code) = run_yq_stdin("del(.base)", M1, &[])?;
    assert_eq!((stdout.as_str(), code), (M1_DEL_BASE_YAML, 0));

    let file = NamedTempFile::new()?;
    std::fs::write(file.path(), M1)?;
    let path = file.path().to_str().expect("temp path is utf-8");

    let (out, code) = run_yq_file("del(.base)", path, &["-i"])?;
    assert_eq!((out.as_str(), code), ("", 0));
    let written = std::fs::read_to_string(file.path())?;
    assert_eq!(written, M1_DEL_BASE_YAML);
    assert!(!written.contains("*base"), "dangling *base in:\n{written}");
    assert!(
        !written.contains("<<: {"),
        "bare <<: {{...}} in:\n{written}"
    );

    let (back_json, back_code) = run_yq_file(".", path, JSON)?;
    assert_eq!((back_json.as_str(), back_code), (M1_DEL_BASE_JSON, 0));
    Ok(())
}

/// Writing through in-sequence `&in`, root `&base`, nested `&mid`, and local override `.a[7].p`
/// under `-i` preserves every merge in `m1.yaml` and matches live `yq` v4.53.3 byte-for-byte.
#[test]
fn test_inplace_write_through_anchors_and_overrides_on_m1_8503() -> Result<()> {
    let want_in_w99 = M1_Z9_YAML
        .replace("z: 9", "z: 3")
        .replace("&in {w: 1}", "&in {w: 99}");
    let want_override_p100 = M1_Z9_YAML
        .replace("z: 9", "z: 3")
        .replace("p: 99", "p: 100");
    let want_base_p50 = M1_Z9_YAML
        .replace("z: 9", "z: 3")
        .replace("&base {p: 1, q: 2}", "&base {p: 50, q: 2}");
    let want_mid_r30 = M1_Z9_YAML.replace("z: 9", "z: 3").replace("r: 3", "r: 30");

    for (filter, want_yaml, probe, want_probe) in [
        (
            ".a[4].w = 99",
            want_in_w99.as_str(),
            "[.a[4].w, .a[5].w, .a[6].w]",
            "[99,99,99]\n",
        ),
        (
            ".a[7].p = 100",
            want_override_p100.as_str(),
            "[.base.p, .a[7].p, .a[7].q]",
            "[1,100,2]\n",
        ),
        (
            ".base.p = 50",
            want_base_p50.as_str(),
            "[.base.p, .mid.p, .a[0].p, .a[3].p, .a[7].p]",
            "[50,50,50,50,99]\n",
        ),
        (
            ".mid.r = 30",
            want_mid_r30.as_str(),
            "[.mid.r, .a[0].r, .a[3].r]",
            "[30,30,30]\n",
        ),
    ] {
        let file = NamedTempFile::new()?;
        std::fs::write(file.path(), M1)?;
        let path = file.path().to_str().expect("temp path is utf-8");

        let (out, code) = run_yq_file(filter, path, &["-i"])?;
        assert_eq!((out.as_str(), code), ("", 0), "{filter}");
        assert_eq!(std::fs::read_to_string(file.path())?, want_yaml, "{filter}");

        let (probed, probe_code) = run_yq_file(probe, path, JSON)?;
        assert_eq!((probed.as_str(), probe_code), (want_probe, 0), "{filter}");
    }
    Ok(())
}

/// Nested merge folding works inductively through 3+ levels and remains fail-closed when `"<<"`
/// is explicitly overwritten or when `--sort-keys` would place an overridden key before `<<`.
#[test]
fn test_nested_merge_deep_chain_and_soundness_declines_8503() -> Result<()> {
    // 3-level nested sequence merge (`x0 -> x1 -> x2 -> a`) captured live from yq v4.53.3.
    const DEEP: &str = "\
x0: &x0 {k0: 0}
x1: &x1 {<<: [*x0, *x0], k1: 1}
x2: &x2 {<<: [*x1, *x1], k2: 2}
a: {<<: *x2}
";
    const WANT_DEEP: &str = "\
x0: &x0 {k0: 0}
x1: &x1 {!!merge <<: [*x0, *x0], k1: 1}
x2: &x2 {!!merge <<: [*x1, *x1], k2: 2}
a: {!!merge <<: *x2, z: 1}
";
    let (out, code) = run_yq_stdin(".a.z = 1", DEEP, &[])?;
    assert_eq!((out.as_str(), code), (WANT_DEEP, 0));

    // Explicitly overwriting the copied `"<<"` on `a[0]` must decline folding `<<: *mid`.
    let (out, code) = run_yq_stdin(r#".a[0]."<<" = {"n": 1}"#, M1, &[])?;
    assert_eq!(code, 0);
    assert!(
        out.contains("  - <<:\n      n: 1\n    r: 3\n    z: 3\n"),
        "expected rewritten <<: {{n: 1}} on a[0], got:\n{out}"
    );

    // Under `--sort-keys`, deleting `&base` while `y` overrides `"1" < "<<"` from `&base` through
    // `&mid` must decline folding `y` so `"1": 999` is not clobbered by `!!merge <<: *mid`.
    const NESTED_SORT_OVERRIDE: &str = "\
base: &base
  \"1\": 1
mid: &mid
  <<: *base
  r: 2
y:
  <<: *mid
  \"1\": 999
  z: 3
";
    let (out, code) = run_yq_stdin("del(.base)", NESTED_SORT_OVERRIDE, &["--sort-keys"])?;
    assert_eq!(
        (out.as_str(), code),
        (
            "mid: &mid\n  \"1\": 1\n  r: 2\ny:\n  \"1\": 999\n  r: 2\n  z: 3\n",
            0
        )
    );
    let (back, back_code) = run_yq_stdin(".y.\"1\"", &out, JSON)?;
    assert_eq!((back.as_str(), back_code), ("999\n", 0));
    Ok(())
}
