//! #5450, #7032: literal (`? |`, `? |-`, `? |+`) and folded (`? >`, `? >-`, `? >+`) block-scalar
//! keys keep their block style through `keys`, `to_entries`, `to_entries | map(.key)`, `map(key)`,
//! `[.[] | key]`, follow-up stages, `-P`, writes, and identity output (yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin;

fn eq(doc: &str, fl: &[&str], f: &str, want: &str) -> Result<()> {
    let (out, code) = run_yq_stdin(f, doc, fl)?;
    assert_eq!((out.as_str(), code), (want, 0), "{fl:?} `{f}` on {doc:?}");
    Ok(())
}

/// Derive `- key: <scalar>\n  value: 1\n` from a 1-element `- <scalar>\n` key listing.
fn as_entry(list: &str) -> String {
    let body = list.strip_prefix("- ").unwrap().strip_suffix('\n').unwrap();
    let mut lines = body.split('\n');
    let mut out = format!("- key: {}", lines.next().unwrap());
    for line in lines {
        out.push_str(if line.is_empty() { "\n" } else { "\n  " });
        out.push_str(line);
    }
    format!("{out}\n  value: 1\n")
}

#[test]
fn test_block_scalar_keys_5450() -> Result<()> {
    let reads = ["keys", "to_entries | map(.key)", "map(key)", "[.[] | key]"];
    for (doc, want) in [
        ("? |-\n  a\n  b\n: 1\n", "- |-\n  a\n  b\n"),
        ("? |\n  a\n  b\n: 1\n", "- |\n  a\n  b\n"),
        ("? |+\n  a\n  b\n\n: 1\n", "- |+\n  a\n  b\n\n"),
        ("? |-\n  a\n: 1\n", "- |-\n  a\n"),
        ("? >-\n  a\n  b\n: 1\n", "- >-\n  a b\n"),
        ("? >\n  a\n  b\n: 1\n", "- >\n  a b\n\n"),
        ("? >-\n  a\n\n  b\n: 1\n", "- >-\n  a\n\n  b\n"),
        ("? |- # kc\n  a\n  b\n: 1\n", "- |- # kc\n  a\n  b\n"),
        ("? &k !t |-\n  a\n  b\n: 1\n", "- &k !t |-\n  a\n  b\n"),
        ("? !!str |-\n  a\n  b\n: 1\n", "- !!str |-\n  a\n  b\n"),
        ("? |2-\n   a\n   b\n: 1\n", "- |2-\n   a\n   b\n"),
        ("? |-\n  <<\n: 1\n", "- |-\n  <<\n"),
        ("? |-\n  \n: 1\n", "- \"\"\n"),
        ("? |-\n  a \n  b\n: 1\n", "- \"a \\nb\"\n"),
    ] {
        for f in reads {
            eq(doc, &[], f, want)?;
        }
        eq(doc, &[], "to_entries", &as_entry(want))?;
    }
    let pair = "? |- # kc\n  a\n  b\n: 1\n\"c\": 2\n";
    let rev = "- \"c\"\n- |- # kc\n  a\n  b\n";
    let nest = "m:\n  ? |-\n    a\n    b\n  : 1\n  \"c\": 2\n";
    let nkeys = "- |-\n  a\n  b\n- \"c\"\n";
    for f in reads {
        eq(pair, &[], &format!("{f} | reverse"), rev)?;
        eq(nest, &[], &format!(".m | {f}"), nkeys)?;
    }
    let mixed = "? |-\n  a\n  b\n: 1\n? >-\n  c\n  d\n: 2\n";
    let sorted = "- |-\n  a\n  b\n- >-\n  c d\n";
    for f in ["keys", "to_entries | map(.key)", "map(key)"] {
        eq(mixed, &[], &format!("{f} | sort"), sorted)?;
    }
    eq(mixed, &[], "keys | unique", sorted)?;
    let (lit, l4) = ("? |-\n  a\n  b\n: 1\n", "- |-\n  a\n  b\n");
    let wk = format!("{nest}k:\n  - |-\n    a\n    b\n  - \"c\"\n");
    let e4 = as_entry(l4);
    let ak = "? &k |-\n  a\n  b\n: 1\n? *k\n: 2\n";
    for (doc, fl, f, want) in [
        (nest, &[][..], ".m | keys | sort", nkeys),
        (nest, &[], ".k = (.m | keys)", wk.as_str()),
        (ak, &[], "keys", "- &k |-\n  a\n  b\n- *k\n"),
        (lit, &[], "keys | . style=\"flow\"", "[\"a\\nb\"]\n"),
        (lit, &["-I=4"], "keys", l4),
        (lit, &["-I=4"], "to_entries", e4.as_str()),
        (lit, &["-o=json", "-I=0"], "keys", "[\"a\\nb\"]\n"),
        (lit, &["--eval-all"], "map(key)", l4),
    ] {
        eq(doc, fl, f, want)?;
    }
    for (doc, f, want) in [
        (lit, "keys", l4),
        ("? |-\n  a\n: 1\n", "keys", "- a\n"),
        ("? |-\n  1\n: 1\n", "keys", "- \"1\"\n"),
        ("? |-\n  yes\n: 1\n", "keys", "- |-\n  yes\n"),
        ("? |-\n  <<\n: 1\n", "keys", "- \"<<\"\n"),
        ("? >\n  a\n  b\n: 1\n", "keys", "- |\n  a b\n"),
        ("? >-\n  a\n  b\n: 1\n", "keys", "- a b\n"),
        ("? &k |-\n  a\n  b\n: 1\n", "keys", "- &k |-\n  a\n  b\n"),
        ("? |-\n  yes\n: 1\n", ".", "\"yes\": 1\n"),
        ("? &k |-\n  a\n  b\n: 1\n", ".", "? &k |-\n  a\n  b\n: 1\n"),
    ] {
        eq(doc, &["-P"], f, want)?;
    }
    Ok(())
}

#[test]
fn test_folded_and_written_block_scalar_keys_7032() -> Result<()> {
    let (fc, fs, fp) = (
        "? >\n  a\n  b\n: 1\n",
        "? >-\n  a\n  b\n: 1\n",
        "? >-\n  a\n\n  b\n: 1\n",
    );
    for (doc, fl, want) in [
        (fc, &[][..], "? >\n  a b\n\n: 1\n"),
        (fs, &[], "\"a b\": 1\n"),
        (fp, &[], fp),
        (fc, &["-I=4"], "? >\n    a b\n\n: 1\n"),
        ("? &k >\n  a\n  b\n: 1\n", &[], "? &k >\n  a b\n\n: 1\n"),
        (fc, &["-P"], "? |\n  a b\n: 1\n"),
        (fs, &["-P"], "a b: 1\n"),
    ] {
        eq(doc, fl, ".", want)?;
    }
    for (k, w) in [
        ("? |-\n  a\n  b\n: 1\n", "? |-\n  a\n  b\n: 1\n"),
        (fc, "? >\n  a b\n\n: 1\n"),
        (fs, "\"a b\": 1\n"),
        ("? |-\n  a\n: 1\n", "\"a\": 1\n"),
        ("? |-\n  <<\n: 1\n", "\"<<\": 1\n"),
    ] {
        eq(&format!("{k}x: 2\n"), &[], ".x = 3", &format!("{w}x: 3\n"))?;
    }
    let dup = "? |-\n  a\n  b\n: 1\n? >-\n  a\n\n  b\n: 2\n";
    let (l130, ds) = ("x".repeat(130), "- |-\n  a\n  b\n- >-\n  a\n\n  b\n");
    let fl130 = format!("? >-\n  {l130}\n: 1\n");
    eq(&fl130, &[], ".", &fl130)?;
    eq(&fl130, &["-P"], ".", &format!("? {l130}\n: 1\n"))?;
    let (k1, k1a) = ("? |-\n  1\n: a\n", "? &k |-\n  1\n: a\n");
    let ddel = "del(.[\"2020-01-01\"]) | .[\"2020-01-01\"] = 2";
    for (doc, f, want) in [
        (dup, "keys | sort", ds),
        (dup, "keys | unique", "- |-\n  a\n  b\n"),
        (k1, ". += {1: \"b\"}", "\"1\": a\n1: b\n"),
        (k1a, ". += {1: \"b\"}", "&k \"1\": a\n1: b\n"),
        ("? |-\n  a\n: 1\n", "(.a | key) = \"c\"", "\"c\": 1\n"),
        (
            "? |-\n  a\n  b\n: 1\n",
            "(.[\"a\\nb\"] | key) = \"c\"",
            "\"c\": 1\n",
        ),
        (k1, ". * {\"1\": \"b\"}", "\"1\": b\n"),
        (k1, ". * {1: \"b\"}", "1: b\n"),
        (
            "? &k |-\n  1\n: a\nb: *k\n",
            ".x = 2",
            "&k \"1\": a\nb: *k\nx: 2\n",
        ),
        ("? |-\n  2020-01-01\n: 1\n", ddel, "\"2020-01-01\": 2\n"),
    ] {
        eq(doc, &[], f, want)?;
    }
    Ok(())
}
