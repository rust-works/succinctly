//! #8900, #8901, #8902: a mapping whose `<<` merge, folded back or left as a copied `<<: *name`,
//! would read back with other values than the filter produced is written as its keys instead
//! (ADR-0018 rule 4(b)).
//!
//! Where folding still matches yq, the expected output was captured live from the pinned `yq`
//! v4.53.3 binary; where a mapping is now expanded, the expected output is succinctly's, and every
//! test also checks that the written text reads back as the value the filter produced.

use std::io::Write as _;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_yq_file, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I=0"];

/// #8900: `a2` merges `a0`, and `w` merges `[*a2, *a0]` with a local `i: 5`.
const R4: &str = "\
a0: &a0
  u: 1
  i: 2
a2: &a2
  <<: *a0
  u: 1
w:
  <<: [*a2, *a0]
  e: 0
  i: 5
";

/// #8901: `m` merges `b`, and `y` holds `p: 0` before `<<: *m`.
const B3: &str = "\
b: &b
  p: 1
m: &m
  <<: *b
  p: 2
y:
  p: 0
  <<: *m
";

/// #8902: `a1` merges `a0`, and `w` holds `p: 0` before `<<: *a1`.
const B2: &str = "\
a0: &a0
  p: 1
a1: &a1
  <<: *a0
  u: 2
w:
  p: 0
  <<: *a1
";

const R4_DEL_EXPANDED: &str = "\
a0: &a0
  i: 2
a2: &a2
  !!merge <<: *a0
  u: 1
w:
  u: 1
  i: 5
  e: 0
";

const B3_EXPANDED: &str = "\
b: &b
  p: 1
m: &m
  !!merge <<: *b
  p: 2
y:
  p: 2
k: 1
";

/// Asserts that `written`, read back, answers `probe` as the filter's own result does on `input`.
fn assert_reads_back(input: &str, filter: &str, written: &str, probe: &str) -> Result<()> {
    let (in_pipeline, code) = run_yq_stdin(&format!("{filter} | {probe}"), input, JSON)?;
    assert_eq!(code, 0);
    let (read_back, code) = run_yq_stdin(probe, written, JSON)?;
    assert_eq!(code, 0);
    assert_eq!(read_back, in_pipeline, "{written}");
    Ok(())
}

#[test]
fn nested_sequence_merge_is_expanded_when_its_fold_would_not_read_back_8900() -> Result<()> {
    let (out, code) = run_yq_stdin("del(.a0.u)", R4, &[])?;
    assert_eq!(code, 0);
    // Was `u: 1` / `i: 5` / `<<: *a0` / `e: 0`, whose `<<` gives `w.i` back as 2.
    assert_eq!(out, R4_DEL_EXPANDED);
    assert_reads_back(R4, "del(.a0.u)", &out, "[.w.u, .w.i, .w.e, .a2.u, .a2.i]")
}

#[test]
fn copied_merge_after_a_local_key_is_spliced_8901() -> Result<()> {
    let (out, code) = run_yq_stdin(".k = 1", B3, &[])?;
    assert_eq!(code, 0);
    // Was `p: 2` / `<<: *b`, which reads back `y.p` as 1.
    assert_eq!(out, B3_EXPANDED);
    assert_reads_back(B3, ".k = 1", &out, "[.y.p, .m.p]")
}

#[test]
fn copied_merge_output_reads_back_as_the_pipeline_value_8902() -> Result<()> {
    let (out, code) = run_yq_stdin(".k = 1", B2, &[])?;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "a0: &a0\n  p: 1\na1: &a1\n  !!merge <<: *a0\n  u: 2\nw:\n  p: 0\n  u: 2\nk: 1\n"
    );
    assert_reads_back(B2, ".k = 1", &out, "[.w.p, .w.u]")
}

#[test]
fn every_route_that_folds_is_guarded_8900() -> Result<()> {
    // -P
    let (out, code) = run_yq_stdin(".k = 1", B3, &["-P"])?;
    assert_eq!(code, 0);
    assert_eq!(out, B3_EXPANDED);
    // --eval-all
    let (out, code) = run_yq_stdin("del(.a0.u)", R4, &["--eval-all"])?;
    assert_eq!(code, 0);
    assert_eq!(out, R4_DEL_EXPANDED);
    // -i
    let mut file = NamedTempFile::new()?;
    file.write_all(R4.as_bytes())?;
    let path = file.path().to_str().unwrap();
    let (out, code) = run_yq_file("del(.a0.u)", path, &["-i"])?;
    assert_eq!(code, 0);
    assert_eq!(out, "");
    assert_eq!(std::fs::read_to_string(path)?, R4_DEL_EXPANDED);
    // --front-matter=process
    let input = format!("---\n{B3}---\nbody\n");
    let (out, code) = run_yq_stdin(".k = 1", &input, &["--front-matter=process"])?;
    assert_eq!(code, 0);
    assert_eq!(out, format!("---\n{B3_EXPANDED}---\nbody\n"));
    Ok(())
}

#[test]
fn a_fold_that_reads_back_stays_folded_8900() -> Result<()> {
    // Under the spec's merge order `y.p` stays 0, so the fold reads back and is kept, as yq
    // (v4.53.3, `--yaml-fix-merge-anchor-to-spec '.k = 1'`) writes it.
    let (out, code) = run_yq_stdin(".k = 1", B3, &["--yaml-fix-merge-anchor-to-spec"])?;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "b: &b\n  p: 1\nm: &m\n  !!merge <<: *b\n  p: 2\ny:\n  p: 0\n  !!merge <<: *m\nk: 1\n"
    );
    // A sound fold over a plain anchor is untouched (yq v4.53.3, `.k = 1`).
    let input = "b: &b\n  p: 1\n  q: 2\ny:\n  <<: *b\n  q: 3\n";
    let (out, code) = run_yq_stdin(".k = 1", input, &[])?;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "b: &b\n  p: 1\n  q: 2\ny:\n  !!merge <<: *b\n  q: 3\nk: 1\n"
    );
    Ok(())
}

/// A copied `<<` sequence that mixes an alias with an inline mapping (`mid`'s own
/// `<<: [*base, {k: 1}]`, copied into `y` by `<<: *mid`) is spliced as an all-alias one is: it was
/// written `<<: [*base, {k: 1}]` after `p: 0`, which reads back `y.p` as 1 where the filter holds 0.
#[test]
fn mixed_copied_merge_sequence_is_spliced_8900() -> Result<()> {
    let input = "\
base: &base
  p: 1
mid: &mid
  <<: [*base, {k: 1}]
  r: 3
y:
  p: 0
  k: 5
  <<: *mid
";
    let (out, code) = run_yq_stdin(".z = 1", input, &[])?;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "base: &base\n  p: 1\nmid: &mid\n  k: 1\n  p: 1\n  r: 3\ny:\n  p: 0\n  k: 5\n  r: 3\nz: 1\n"
    );
    assert_reads_back(input, ".z = 1", &out, "[.y.p, .y.k, .y.r]")
}
