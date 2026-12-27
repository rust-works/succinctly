//! #9215 (Group 3): rebuilt/reordered sequences preserve mis-tagged bool/null text (yq v4.53.3).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str =
    "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n";

#[test]
fn rebuilt_and_reordered_sequences_keep_tagged_text_9215() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (DOC, ".d -= [null]", "n: 0\nd: [!!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d |= . - [5]", DOC),
        (DOC, ".d |= unique_by((.))", DOC),
        (DOC, ".d |= (. | .[1:])", "n: 0\nd: [!!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d = [.d[1], .d[0]]", "n: 0\nd: [!!bool d1, !!null d0]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d |= [.[1], .[9]]", "n: 0\nd: [!!bool d1, null]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        (DOC, ".d = [.z] + .d", "n: 0\nd: [!!null z1, !!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        ("- !!null wrong\n- [!!null right, !!bool d1]\n", ".[1] |= [.[0]] + .", "- !!null wrong\n- [!!null right, !!null right, !!bool d1]\n"),
        ("- [!!null wrong]\n- [[!!null right], !!bool d1]\n", ".[1] |= .[0] + .", "- [!!null wrong]\n- [!!null right, [!!null right], !!bool d1]\n"),
        (DOC, ".x = (.d | reverse)", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!bool d1, !!null d0]\n"),
        (DOC, ".x = (.d | .[1:])", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx:\n  - !!bool d1\n"),
        (DOC, ".x = (.d - [5])", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null d0, !!bool d1]\n"),
        (DOC, ".x = .d | .x -= [5] | .x[0] = null", "n: 0\nd: [!!null d0, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\nx: [!!null null, !!bool d1]\n"),
        (DOC, ".d[0] = null | .d |= sort", "n: 0\nd: [!!null null, !!bool d1]\nm: {t: !!bool t1, u: !!null u1}\nz: !!null z1\n"),
        ("d: [!!null d0, 5, !!null d2, !!bool maybe, !!bool nope]\nk: [5]\n", ".d -= .k", "d: [!!null d0, !!null d2, !!bool maybe, !!bool nope]\nk: [5]\n"),
        ("d: [!!bool maybe, !!bool alpha, false, true]\n", ".d |= sort", "d: [!!bool maybe, !!bool alpha, false, true]\n"),
        ("d: [!!null d0, !!bool d1, 1, 1]\n", ".d |= unique", "d: [!!null d0, !!bool d1, 1]\n"),
        ("d: [{k: 2, v: !!null b}, {k: 1, v: !!null a}]\n", ".d |= sort_by(.k)", "d: [{k: 1, v: !!null a}, {k: 2, v: !!null b}]\n"),
        ("d: [{k: 1, v: !!null b}, {k: 1, v: !!null a}, {k: 2, v: !!bool c}]\n", ".d |= unique_by(.k)", "d: [{k: 1, v: !!null b}, {k: 2, v: !!bool c}]\n"),
        ("d: [!!null d0, 5, !!bool d1]\n", ".d |= map(select(. != 5))", "d: [!!null d0, !!bool d1]\n"),
        ("d: [{a: 1, b: !!null d0}, {a: 2, b: !!bool d1}]\n", ".d |= map(.a += 1)", "d: [{a: 2, b: !!null d0}, {a: 3, b: !!bool d1}]\n"),
        ("d: [{a: 1, b: !!null d0}, {a: 2, b: !!bool d1}]\n", ".d |= map(.b = null)", "d: [{a: 1, b: !!null null}, {a: 2, b: null}]\n"),
        ("[!!null d0, 5, !!bool d1]\n", ". -= [5]", "[!!null d0, !!bool d1]\n"),
        ("a: [[!!bool d1, !!null d0], [!!null d2, 5]]\n", ".a[0] |= sort | .a[1] -= [5]", "a: [[!!null d0, !!bool d1], [!!null d2]]\n"),
        ("d:\n  - !!bool d1\n  - !!null d0\nx: [9]\n", ".x = (.d | sort)", "d:\n  - !!bool d1\n  - !!null d0\nx: [!!null d0, !!bool d1]\n"),
        ("1: a\nd: [!!null d0, 5, !!bool d1]\n", "del(.q) | .d -= [5]", "1: a\nd: [!!null d0, !!bool d1]\n"),
    ];
    for &(doc, flt, exp) in rows {
        let res = run_yq_stdin_with_stderr(flt, doc, &[])?;
        assert_eq!(res, (exp.into(), String::new(), 0), "{flt}");
    }
    let jargs = ["-o=json", "-I=0"];
    let js = run_yq_stdin_with_stderr(".d |= sort", "d: [!!bool d1, !!null d0]\n", &jargs)?;
    assert_eq!(js, ("{\"d\":[null,false]}\n".into(), String::new(), 0));
    #[rustfmt::skip]
    let gone_rows: &[(&str, &str, &[&str])] = &[
        (DOC, ".d |= map(null)", &["d0", "d1"]),
        (DOC, ".x = (.d | map(.) | sort)", &[]),
        ("d: [!!null b, !!null a]\n", ".d |= sort", &["a", "b"]),
        ("d: [{k: 1, v: !!null b}, {k: 2, v: !!null a}]\n", ".d |= sort_by(.v)", &["a", "b"]),
        ("d: [{k: ~, v: !!bool a}, {k: null, v: !!bool b}]\n", ".d |= sort_by(.k)", &["a", "b"]),
        ("n: 0\nd: [{k: ~, v: !!bool a}, {k: null, v: !!bool b}]\n", ".n = 1 | .d |= sort_by(.k)", &["a", "b"]),
        ("n: 0\nd: [~, null, !!bool a]\n", ".n = 1 | .d |= sort", &["a", "[~, null"]),
        ("d: [[~, !!bool a], [null, !!bool b]]\n", ".d |= sort_by(.[0])", &["a", "b"]),
        ("d: [!!bool a, !!bool b]\n", ".d |= sort_by(key == 0)", &["a", "b"]),
        ("d: [!!bool a, !!bool b]\n", ".d |= sort_by((path | .[-1]) == 0)", &["a", "b"]),
        ("d: [{1: a, v: !!null d0}, 5]\n", "del(.q) | .d -= [5]", &["d0"]),
        ("a: [[{1: a, v: !!null d0}, 5]]\n", "del(.q) | .a[0] -= [5]", &["d0"]),
        ("d: [!!bool d1, False]\n", ".d -= [false]", &["d1"]),
        ("d: [false, !!bool maybe, null, !!null d0]\n", ".d |= unique", &["maybe", "d0"]),
        ("a: &a [!!null d0, 5, !!bool d1]\nb: *a\n", ".a -= [5]", &["d0", "d1"]),
    ];
    for &(doc, flt, gone) in gone_rows {
        let (out, err, code) = run_yq_stdin_with_stderr(flt, doc, &[])?;
        assert_eq!((err.as_str(), code), ("", 0), "{flt}");
        for text in gone {
            assert!(!out.contains(text), "{flt}: {out:?}");
        }
    }
    Ok(())
}
