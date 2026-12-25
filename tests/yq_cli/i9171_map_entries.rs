//! #9171 (part 5): presentation across built-mapping multi-value, repeated, and computed-key
//! entries and sequence `with_entries(...)` (live yq v4.53.3 captures + `-o=json` read-back).

use crate::run_yq_stdin;
use anyhow::Result;

const JSON: &[&str] = &["-o", "json", "-I0"];
const DOC: &str = concat!(
    "n: 5 # cn\ni: !!int 7 # ci\ns: \"hi\" # cs\nq: 'sq' # cq\nt: !!str 1 # ct\n",
    "cs: !custom \"hi\" # ccs\nc3: !custom \"3\" # c3\na: &anc \"val\" # ca\nb: *anc # cb\n",
    "m: {x: 1} # cm\narr: [1, 2] # carr\nbm:\n  x: 1 # cx\nba:\n  - 1 # c0\nem: {}\ne:\n",
);

fn ok(input: &str, filter: &str, want: &str) -> Result<()> {
    let (got, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!((got.as_str(), code), (want, 0), "`{filter}`");
    assert_eq!(run_yq_stdin(".", want, JSON)?.1, 0, "`{filter}` read-back");
    Ok(())
}

fn sound(input: &str, filter: &str, want_json: &str) -> Result<()> {
    let (yaml, code) = run_yq_stdin(filter, input, &[])?;
    assert_eq!(code, 0, "`{filter}`");
    assert!(!yaml.contains("*anc"), "dangling *anc: {yaml:?}");
    assert_eq!(run_yq_stdin(".", &yaml, JSON)?, (want_json.into(), 0));
    Ok(())
}

#[test]
fn test_built_mapping_entries_9171() -> Result<()> {
    let ns = "k: 5 # cn\nk: \"hi\" # cs\n";
    let mq = "a: 'sq' # cq\nk: 5 # cn\na: 'sq' # cq\nk: \"hi\" # cs\n";
    let mf = "a: {x: 1} # cm\nk:\n  x: 1\na: {x: 1} # cm\nk: [1, 2] # carr\n";
    let ma = "a: &anc \"val\" # ca\nk: 5 # cn\na: &anc \"val\" # ca\nk: *anc # cb\n";
    for (f, w) in [
        (r#"{"a": .q, "k": (.n, .s)}"#, mq),
        (r#"{"k": (.n, 99)}"#, "k: 5 # cn\nk: 99\n"),
        (r#".n as $x | {"k": ($x, .s)}"#, ns),
        (r#"{"k": ((.n, .s) | select(. != 5))}"#, "k: \"hi\" # cs\n"),
        (r#"{"a": .m, "k": (.m, .arr)}"#, mf),
        (r#"{"a": .a, "k": (.n, .b)}"#, ma),
        ("{(.s): (.n, .q)}", "hi: 5 # cn\nhi: 'sq' # cq\n"),
        (r#"{"k": .t, "k": .q}"#, "k: !!str sq # cq\n"),
        (r#"{"k": .i, "k": .n}"#, "k: !!int 5 # cn\n"),
        (r#"{"k": .n, "k": .i}"#, "k: !!int 7 # ci\n"),
        (r#"{"k": .q, "k": .cs}"#, "k: !custom 'hi' # ccs\n"),
        (r#"{"k": .q, "k": .c3}"#, "k: !custom \"3\" # c3\n"),
        (r#"{"k": .q, "k": .e}"#, "k: # cq\n"),
        (r#"{"k": .q, "k": .b}"#, "k: val\n"),
        ("{(.a): .b}", "&anc \"val\": *anc # cb\n"),
        (r#"{"a": .n, (.q): .m}"#, "a: 5 # cn\n'sq': # cq\n  x: 1\n"),
        ("{(.q): .bm}", "'sq': # cq\n  x: 1 # cx\n"),
        ("{(.q): .ba}", "'sq': # cq\n  - 1 # c0\n"),
        ("{(.q): .em}", "'sq': {}\n"),
        ("{(.s): .nope}", "\"hi\": null # cs\n"),
        ("{(.nope): .n}", "null: 5 # cn\n"),
        ("{(.b): .n}", "val: 5 # cn\n"),
    ] {
        ok(DOC, f, w)?;
    }
    let (multi_yaml, multi_code) = run_yq_stdin(r#"{"k": (.b, .n)}"#, DOC, &[])?;
    assert_eq!(multi_code, 0);
    assert!(
        !multi_yaml.contains("*anc"),
        "dangling *anc: {multi_yaml:?}"
    );
    assert!(multi_yaml.contains("k: 5 # cn\n"), "{multi_yaml:?}");
    assert_eq!(
        run_yq_stdin(r#"{"k": (.b, .n)}"#, DOC, JSON)?,
        ("{\"k\":\"val\"}\n{\"k\":5}\n".into(), 0)
    );
    sound(DOC, "{(.s): .b}", "{\"hi\":\"val\"}\n")?;
    let bad = "n: 5 # c\nbad: \"x\\qy\"\n";
    assert_ne!(run_yq_stdin(r#"{"k": (.n, error("e"))}"#, DOC, &[])?.1, 0);
    assert_ne!(run_yq_stdin(r#"{"k": (.n, .bad)}"#, bad, &[])?.1, 0);
    let j = "{\"a\":\"sq\",\"k\":5}\n{\"a\":\"sq\",\"k\":\"hi\"}\n";
    assert_eq!(run_yq_stdin(r#"{"a": .q, "k": (.n, .s)}"#, DOC, JSON)?.0, j);
    assert_eq!(run_yq_stdin("{(.t): .n}", DOC, JSON)?.0, "{\"1\":5}\n");
    Ok(())
}

#[test]
fn test_with_entries_over_sequence_9171() -> Result<()> {
    let blk = "# h\n- \"a\" #0\n- 'b' #1\n- !t 3 #2\n- &anc {x: 1} #3\n- *anc #4\n";
    let b0 = "# h\n0: \"a\" #0\n1: 'b' #1\n2: !t 3 #2\n3: &anc {x: 1} #3\n4: *anc #4\n";
    let b1 = "# h\n1: 'b' #1\n2: !t 3 #2\n3: &anc {x: 1} #3\n4: *anc #4\n";
    let flw = "# h\n[\"a\", 'b', !t 3] # fc\n";
    let f0 = "# h\n0: \"a\"\n1: 'b'\n2: !t 3\n";
    let (seq, num) = (
        "- \"a\" #0\n- 'b' #1\n",
        "- 10 #0\n- !!int 20 #1\n- !c 30 #2\n",
    );
    let fld = "x: # c\n  - \"a\" #0\n  - 'b' #1\n";
    let x0 = "x: # c\n  0: \"a\" #0\n  1: 'b' #1\n";
    let (xf, mp) = ("x: [\"a\", 'b'] # c\n", "b: \"1\" #1\na: 'x' #2\n");
    let m2 = "m: {a: 1, b: \"x\"}\nz: 3 #3\n";
    let s2 = "with_entries(select(.key > 0) | .value = 9)";
    let s3 = "with_entries(select(.key > 0) | .value += 1 | .key += 10)";
    let v1 = "with_entries(.value |= . + \"!\")";
    let v2 = "with_entries(.value += 1)";
    let m1f = ". |= with_entries(.) | sort_keys(.)";
    let m2f = "sort_keys(.) | .m |= with_entries(select(.key != \"a\"))";
    for (doc, flt, want) in [
        (blk, "with_entries(.)", b0),
        (blk, "with_entries(select(.key > 0))", b1),
        (seq, v1, "0: \"a!\" #0\n1: 'b!' #1\n"),
        (
            seq,
            "with_entries(.key += 10)",
            "10: \"a\" #0\n11: 'b' #1\n",
        ),
        (num, v2, "0: 11 #0\n1: !!int 21 #1\n2: !c 31 #2\n"),
        (num, s2, "1: !!int 9 #1\n2: !c 9 #2\n"),
        (num, s3, "11: !!int 21 #1\n12: !c 31 #2\n"),
        (blk, ". |= with_entries(.)", b0),
        (flw, ". |= with_entries(.)", f0),
        (
            flw,
            ". |= with_entries(select(.key > 99))",
            "# h\n{} # fc\n",
        ),
        (fld, ".x |= with_entries(.)", x0),
        (xf, ".x |= with_entries(select(.key > 0))", "x:\n  1: 'b'\n"),
        (xf, ".x |= with_entries(select(.key > 99))", "x: {} # c\n"),
        (mp, m1f, "a: 'x' #2\nb: \"1\" #1\n"),
        (m2, m2f, "m: {b: \"x\"}\nz: 3 #3\n"),
    ] {
        ok(doc, flt, want)?;
    }
    sound(
        blk,
        "with_entries(select(.key == 4))",
        "{\"4\":{\"x\":1}}\n",
    )?;
    let bj = "{\"0\":\"a\",\"1\":\"b\",\"2\":3,\"3\":{\"x\":1},\"4\":{\"x\":1}}\n";
    assert_eq!(run_yq_stdin("with_entries(.)", blk, JSON)?.0, bj);
    Ok(())
}
