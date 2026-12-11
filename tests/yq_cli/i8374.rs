//! `path(.[$k])` over a sequence, for a key that reads no input, is walked like the literal index
//! `path(.[k])` (#8374): it no longer copies the whole document, which cost 0.91 s for 40 calls over
//! a 2.2M-item sequence where `.[$k]` cost 0.28 s (Apple M4 Pro). What it answers stays as it was, including where
//! the computed key answers otherwise than the literal one (a mapping's `"k"` key, a negative key
//! reported as written). `path(f)` is a jq builtin, so these run under `--jq-extensions`.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "a: [x, y, z]\nm: {\"1\": one}\nn: 01\nb:\n  c: [p, q]\n";

#[test]
fn path_of_a_computed_index_answers_as_before() -> Result<()> {
    for (filter, want) in [
        (
            "[range(0;3) as $j | path(.a[$j])]",
            r#"[["a",0],["a",1],["a",2]]"#,
        ),
        ("path(.a[1+1])", r#"["a",2]"#),
        ("5 as $k | path(.a[$k])", r#"["a",5]"#),
        ("1 as $k | path(.b.c[$k])", r#"["b","c",1]"#),
        ("(0 - 1) as $k | path(.a[$k])", r#"["a",-1]"#),
        // Over a mapping the key is the key "1".
        ("1 as $k | path(.m[$k])", r#"["m","1"]"#),
        ("1 as $k | path(.b[$k])", r#"["b","1"]"#),
        ("1 as $k | path(.missing[$k])", r#"["missing",1]"#),
        // A key read from the document, and a float key, keep their own route.
        (".n as $k | path(.a[$k])", r#"["a",1]"#),
        ("1.0 as $k | path(.a[$k])", r#"["a",1.0]"#),
    ] {
        let (out, code) = run_yq_stdin(filter, DOC, &["--jq-extensions", "-o=json", "-I=0"])?;
        assert_eq!((out.trim_end(), code), (want, 0), "{filter}");
    }
    Ok(())
}

/// Walked, the path validates what `path(.a[1])` validates (#2168), so a fault outside it no
/// longer raises; a key the walk declines still copies the document and raises on it.
#[test]
fn path_of_a_computed_index_validates_what_the_literal_one_does() -> Result<()> {
    let doc = "a: [1, 2]\nm: {x: 1}\nb: \"\\x\"\n";
    let args = &["--jq-extensions", "-o=json", "-I=0"];
    let (out, code) = run_yq_stdin("1 as $k | path(.a[$k])", doc, args)?;
    assert_eq!((out.trim_end(), code), (r#"["a",1]"#, 0));
    for filter in ["1 as $k | path(.m[$k])", "(0 - 1) as $k | path(.a[$k])"] {
        let (_, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!(code, 1, "{filter}");
    }
    Ok(())
}
