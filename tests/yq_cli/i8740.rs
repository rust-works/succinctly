//! A quoted `"<<"` (or `!!str <<`) key is a string to a lookup and to `.[]`, where it was read as a
//! merge key (#8740). Every expected output is yq v4.53.3's.

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o=json", "-I=0"];

const SPELLINGS: [&str; 3] = ["\"<<\"", "'<<'", "!!str <<"];

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for spelled in SPELLINGS {
        let doc = doc.replace("KEY", spelled);
        for (filter, expected) in rows {
            let got = run_yq_stdin(filter, &doc, JSON)?;
            assert_eq!(got, ((*expected).to_string(), 0), "{filter} over {doc:?}");
        }
    }
    Ok(())
}

#[test]
fn a_scalar_under_a_quoted_merge_key_is_read_8740() -> Result<()> {
    check(
        "m:\n  KEY: shl\n  b: 2\n",
        &[
            (".m[\"<<\"]", "\"shl\"\n"),
            (".m[]", "\"shl\"\n2\n"),
            (".m | map(.)", "[\"shl\",2]\n"),
        ],
    )
}

#[test]
fn a_mapping_under_a_quoted_merge_key_is_not_merged_into_a_lookup_8740() -> Result<()> {
    for doc in [
        "x: &x {a: 1}\nm:\n  KEY: *x\n  b: 2\n",
        "m:\n  KEY: {a: 1}\n  b: 2\n",
    ] {
        check(
            doc,
            &[
                (".m.a", "null\n"),
                (".m[\"<<\"]", "{\"a\":1}\n"),
                (".m[]", "{\"a\":1}\n2\n"),
                (".m | map(.)", "[{\"a\":1},2]\n"),
                (".m | .a // \"none\"", "\"none\"\n"),
                ("[.m] | .[] | .a", "null\n"),
                (".m.a | path", "[\"m\",\"a\"]\n"),
            ],
        )?;
    }
    Ok(())
}

/// A merge source's own quoted key is not followed either.
#[test]
fn a_quoted_merge_key_inside_a_merge_source_8740() -> Result<()> {
    check(
        "x: &x {a: 1}\ny: &y\n  KEY: *x\n  d: 4\nm:\n  <<: *y\n  b: 2\n",
        &[(".m.a", "null\n"), (".m[]", "{\"a\":1}\n4\n2\n")],
    )
}

/// A plain `<<`, tagged `!!merge` or not, merges as before.
#[test]
fn a_plain_merge_key_still_merges_8740() -> Result<()> {
    for key in ["<<", "!!merge <<"] {
        let doc = format!("x: &x {{a: 1}}\nm:\n  {key}: *x\n  b: 2\n");
        for (filter, expected) in [(".m.a", "1\n"), (".m[]", "1\n2\n")] {
            let got = run_yq_stdin(filter, &doc, JSON)?;
            assert_eq!(got, (expected.to_string(), 0), "{filter} over {doc:?}");
        }
    }
    Ok(())
}

/// A write at `.m.a` no longer goes through the quoted key into the anchored mapping.
#[test]
fn a_write_does_not_reach_the_anchor_through_a_quoted_key_8740() -> Result<()> {
    let doc = "x: &x {a: 1}\nm:\n  \"<<\": *x\n  b: 2\n";
    for filter in [".m.a = 5", "del(.m.a)"] {
        let got = run_yq_stdin(filter, doc, &[])?;
        assert!(got.0.starts_with("x: &x {a: 1}\n"), "{filter}: {got:?}");
        assert_eq!(got.1, 0, "{filter}");
    }
    Ok(())
}

/// JSON output and `explode` merge a quoted key, as yq's do.
#[test]
fn json_output_and_explode_still_merge_a_quoted_key_8740() -> Result<()> {
    let doc = "x: &x {a: 1}\nm:\n  \"<<\": *x\n  b: 2\n";
    for filter in [".m", "explode(.) | .m"] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, ("{\"a\":1,\"b\":2}\n".to_string(), 0), "{filter}");
    }
    Ok(())
}
