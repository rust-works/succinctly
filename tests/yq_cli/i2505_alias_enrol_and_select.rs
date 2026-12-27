//! #2505: alias-group enrolment from iterated targets and `+=`/`-=`, plus filtered (`select`)
//! and computed-index (`.c[.i]`) targets. Captured live from yq v4.53.3; ADR-0018 rule 4(a)
//! expands forward/dangling `*x`.

use anyhow::Result;

use crate::run_yq_stdin;

fn check_rows(rows: &[(&str, &str, &str, &str)]) -> Result<()> {
    for &(input, filter, yaml_want, json_want) in rows {
        let (yaml, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((yaml.as_str(), code), (yaml_want, 0), "yaml {filter}");
        let (json, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!((json.as_str(), code), (json_want, 0), "json {filter}");
        let (rt, code) = run_yq_stdin(".", &yaml, &["-o=json", "-I=0"])?;
        assert_eq!((rt.as_str(), code), (json_want, 0), "rt {filter}");
    }
    Ok(())
}

fn check_sound_rt(rows: &[(&str, &str, Option<&str>)]) -> Result<()> {
    for &(input, filter, json_want) in rows {
        let (yaml, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!(code, 0, "yaml rc {filter}");
        let (json, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "json rc {filter}");
        if let Some(want) = json_want {
            assert_eq!(json, want, "json {filter}");
        }
        let (rt, code) = run_yq_stdin(".", &yaml, &["-o=json", "-I=0"])?;
        assert_eq!((rt.as_str(), code), (json.as_str(), 0), "rt {filter}");
    }
    Ok(())
}

#[test]
fn test_alias_group_enrol_iterated_and_compound_2505() -> Result<()> {
    const SC: &str = "a: &x 1\nb: *x\n";
    const C2: &str = "a: &x 1\nb: *x\nc: [0, 0]\n";
    const ESEQ: &str = "a: &x 1\nb: *x\nc: []\n";
    const MRG: &str = "a: &x 1\nb: *x\nbase: &base\n  m: 0\nc:\n  <<: *base\n  p: 0\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str, &str)] = &[
        (C2, ".c[] = .b | .a = 5", "a: &x 5\nb: *x\nc: [*x, *x]\n", "{\"a\":5,\"b\":5,\"c\":[5,5]}\n"),
        ("a: &x 1\nb: *x\nc:\n  p: 0\n  q: 0\n", ".c[] = .b | .a = 5", "a: &x 5\nb: *x\nc:\n  p: *x\n  q: *x\n", "{\"a\":5,\"b\":5,\"c\":{\"p\":5,\"q\":5}}\n"),
        ("a: &x 1\nb: *x\nc:\n  - k: 0\n  - k: 1\n", ".c[].k = .b | .a = 5", "a: &x 5\nb: *x\nc:\n  - k: *x\n  - k: *x\n", "{\"a\":5,\"b\":5,\"c\":[{\"k\":5},{\"k\":5}]}\n"),
        ("a: &x {k: 1}\nb: *x\nc: [0, 0]\n", ".c[] = .b | .c[0].k = 5", "a: &x {k: 5}\nb: *x\nc: [*x, *x]\n", "{\"a\":{\"k\":5},\"b\":{\"k\":5},\"c\":[{\"k\":5},{\"k\":5}]}\n"),
        (C2, ".c[] = [.b] | .a = 5", "a: &x 5\nb: *x\nc: [[*x], [*x]]\n", "{\"a\":5,\"b\":5,\"c\":[[5],[5]]}\n"),
        (C2, ".c[] = .b | .c[0] = 9 | .a = 5", "a: &x 5\nb: *x\nc: [9, *x]\n", "{\"a\":5,\"b\":5,\"c\":[9,5]}\n"),
        ("a: &x 1\nc: [*x, *x]\n", ".c[] = 1 | .a = 5", "a: &x 5\nc: [1, 1]\n", "{\"a\":5,\"c\":[1,1]}\n"),
        ("c: [0, 0]\na: &x 1\nb: *x\n", ".c[] = .b | .a = 5", "c: [5, 5]\na: &x 5\nb: *x\n", "{\"c\":[5,5],\"a\":5,\"b\":5}\n"),
        ("x: &x 1\nm:\n  a: {k: *x}\n  b: 1\n", ".m[] = .m.a.k? | .x = 5", "x: &x 5\nm:\n  a: *x\n  b: 1\n", "{\"x\":5,\"m\":{\"a\":5,\"b\":1}}\n"),
        ("a: &x 1\nb: *x\nc: 5\n", ".c[] = .b | .a = 5", "a: &x 5\nb: *x\nc: 5\n", "{\"a\":5,\"b\":5,\"c\":5}\n"),
        ("a: &x 1\nb: *x # bc\n", ".c += .b | .a = 5", "a: &x 5\nb: *x # bc\nc: *x # bc\n", "{\"a\":5,\"b\":5,\"c\":5}\n"),
        ("a: &x 1\nb: *x\nc: ~\n", ".c += .b | .a = 5", "a: &x 5\nb: *x\nc: *x\n", "{\"a\":5,\"b\":5,\"c\":5}\n"),
        ("a: &x 1\nb: *x\nc: ~\n", ".c -= .b | .a = 5", "a: &x 5\nb: *x\nc: *x\n", "{\"a\":5,\"b\":5,\"c\":5}\n"),
        ("a: &x {k: 1}\nb: *x\n", ".c -= .b | .c.k = 5", "a: &x {k: 5}\nb: *x\nc: *x\n", "{\"a\":{\"k\":5},\"b\":{\"k\":5},\"c\":{\"k\":5}}\n"),
        ("a: &x [1]\nb: *x\n", ".c += .b | .a[0] = 5", "a: &x [5]\nb: *x\nc: *x\n", "{\"a\":[5],\"b\":[5],\"c\":[5]}\n"),
        (ESEQ, ".c += [.b] | .a = 5", "a: &x 5\nb: *x\nc:\n  - *x\n", "{\"a\":5,\"b\":5,\"c\":[5]}\n"),
        ("a: &x {k: 1}\nb: *x\nc: []\n", ".c += .b | .c[0].k = 5", "a: &x {k: 5}\nb: *x\nc:\n  - *x\n", "{\"a\":{\"k\":5},\"b\":{\"k\":5},\"c\":[{\"k\":5}]}\n"),
        ("a: &x 1\nb: *x\nc: {p: 0}\n", ".c += {\"q\": .b} | .a = 5", "a: &x 5\nb: *x\nc: {p: 0, q: *x}\n", "{\"a\":5,\"b\":5,\"c\":{\"p\":0,\"q\":5}}\n"),
        ("a: &x 1\nb: [*x]\nc: [0]\n", ".c += .b | .a = 5", "a: &x 5\nb: [*x]\nc: [0, *x]\n", "{\"a\":5,\"b\":[5],\"c\":[0,5]}\n"),
        ("a: &x 1\nb: {k: *x}\nc: {p: 0}\n", ".c += .b | .a = 5", "a: &x 5\nb: {k: *x}\nc: {p: 0, k: *x}\n", "{\"a\":5,\"b\":{\"k\":5},\"c\":{\"p\":0,\"k\":5}}\n"),
        (SC, ".c -= .b | .d += .c | .a = 5", "a: &x 5\nb: *x\nc: *x\nd: *x\n", "{\"a\":5,\"b\":5,\"c\":5,\"d\":5}\n"),
        (ESEQ, ".c += .b | .c += .b | .a = 5", "a: &x 5\nb: *x\nc:\n  - *x\n  - *x\n", "{\"a\":5,\"b\":5,\"c\":[5,5]}\n"),
        (SC, ".c += .b | .c = 9 | .a = 5", "a: &x 5\nb: *x\nc: 9\n", "{\"a\":5,\"b\":5,\"c\":9}\n"),
        (SC, ".c += .b | del(.a)", "b: 1\nc: 1\n", "{\"b\":1,\"c\":1}\n"),
        ("c: []\na: &x 1\nb: *x\n", ".c += .b | .a = 5", "c:\n  - 5\na: &x 5\nb: *x\n", "{\"c\":[5],\"a\":5,\"b\":5}\n"),
        ("a: &x 1\nb: *x\nc: [[], [0]]\n", ".c[] += .b | .a = 5", "a: &x 5\nb: *x\nc: [[*x], [0, *x]]\n", "{\"a\":5,\"b\":5,\"c\":[[5],[0,5]]}\n"),
        ("a: &x 1\nb: *x\nc: [null, null]\n", ".c[] += .b | .a = 5", "a: &x 5\nb: *x\nc: [*x, *x]\n", "{\"a\":5,\"b\":5,\"c\":[5,5]}\n"),
        ("a: &x [1]\nb: *x\nc: [null, [0]]\n", ".c[] += .b | .a[0] = 5", "a: &x [5]\nb: *x\nc: [*x, [0, 1]]\n", "{\"a\":[5],\"b\":[5],\"c\":[[5],[0,1]]}\n"),
        (ESEQ, ".c[] += .b | .a = 5", "a: &x 5\nb: *x\nc: []\n", "{\"a\":5,\"b\":5,\"c\":[]}\n"),
    ];
    check_rows(rows)?;
    #[rustfmt::skip]
    check_sound_rt(&[
        (MRG, ".c[] = .b | .base.m = 1 | .a = 5", Some("{\"a\":5,\"b\":5,\"base\":{\"m\":1},\"c\":{\"m\":1,\"p\":5}}\n")),
        (MRG, ".c[] = .b | .c.m = 1 | .a = 5", Some("{\"a\":5,\"b\":5,\"base\":{\"m\":1},\"c\":{\"m\":1,\"p\":5}}\n")),
        ("a: &x 1\nb: *x\nbase: &base\n  m: null\nc:\n  <<: *base\n  p: null\n", ".c[] += .b | .a = 5", None),
        ("a: &x 1\nb: *x\nc:\n  p: 1\n  p: 2\n", ".c[] = .b | .a = 5", None),
        ("a: &x 1\nb: *x\nc: &y null\nd: *y\n", ".c += .b | .a = 5", None),
        ("a: &x [1]\nb: *x\nc: [null, [*x]]\n", ".c[] += .b | .a[0] = 5", None),
    ])?;
    let ov_in = "a: &x 1\nc:\n  p: {k: *x}\n  q: 0\n";
    let (ov_y, c1) = run_yq_stdin(".c[] = [.c.p.k?, 1] | .a = 5", ov_in, &[])?;
    let (ov_j, c2) = run_yq_stdin(".c[] = [.c.p.k?, 1] | .a = 5", ov_in, &["-o=json", "-I=0"])?;
    assert_eq!((c1, c2, ov_y.matches("*x").count()), (0, 0, 1), "{ov_y}");
    assert_eq!(
        run_yq_stdin(".", &ov_y, &["-o=json", "-I=0"])?,
        (ov_j.clone(), 0)
    );
    assert!(
        ov_j.contains("\"p\":[5,1]") && !ov_j.contains("\"q\":[5"),
        "{ov_j}"
    );
    for (i, f) in [
        ("a: &x 1\nb: *x\nc: 2\n", ".c += .b | .a = 5"),
        ("a: &x {k: 1}\nb: *x\nc: {}\n", ".c += .b | .a.k = 5"),
    ] {
        assert_eq!(run_yq_stdin(f, i, &[])?.1, 1, "refusal {f}");
    }
    Ok(())
}

#[test]
fn test_filtered_and_computed_targets_2505() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str, &str)] = &[
        ("a: &x 1\nb: *x # bc\nc:\n  - 10\n  - 20\n  - 30\n", "(.c[] | select(. > 15)) = .b | .a = 5", "a: &x 5\nb: *x # bc\nc:\n  - 10\n  - *x # bc\n  - *x # bc\n", "{\"a\":5,\"b\":5,\"c\":[10,5,5]}\n"),
        ("a: &x 1\nb: *x # bc\nc:\n  - k: 1\n    v: 10\n  - k: 2\n    v: 20\n", "(.c[] | select(.k == 2)).v = .b | .a = 5", "a: &x 5\nb: *x # bc\nc:\n  - k: 1\n    v: 10\n  - k: 2\n    v: *x # bc\n", "{\"a\":5,\"b\":5,\"c\":[{\"k\":1,\"v\":10},{\"k\":2,\"v\":5}]}\n"),
        ("b: \"hi\" # bc\nc:\n  p: 1\n  q: 2\n  r: 'old' # rc\n", "(.c[] | select(. != 1)) = .b", "b: \"hi\" # bc\nc:\n  p: 1\n  q: \"hi\" # bc\n  r: 'hi' # bc\n", "{\"b\":\"hi\",\"c\":{\"p\":1,\"q\":\"hi\",\"r\":\"hi\"}}\n"),
        ("b: !foo [1, 2] # bc\nc:\n  - 10\n  - 20\n", "(.c[] | select(. == 20)) = .b", "b: !foo [1, 2] # bc\nc:\n  - 10\n  - !foo [1, 2] # bc\n", "{\"b\":[1,2],\"c\":[10,[1,2]]}\n"),
        ("a: &x 1\nb: *x\nc: [10, 20]\n", "(.c[] | select(. > 15)) = [.b] | .a = 5", "a: &x 5\nb: *x\nc: [10, [*x]]\n", "{\"a\":5,\"b\":5,\"c\":[10,[5]]}\n"),
        ("a: &x 1\nb: *x\nc: [10, 20]\n", "(.c[] | select(. > 99)) = .b", "a: &x 1\nb: *x\nc: [10, 20]\n", "{\"a\":1,\"b\":1,\"c\":[10,20]}\n"),
        ("a: &x 1\nb: *x\nc: [null, 0, null]\n", "(.c[] | select(. == null)) += .b | .a = 5", "a: &x 5\nb: *x\nc: [*x, 0, *x]\n", "{\"a\":5,\"b\":5,\"c\":[5,0,5]}\n"),
        ("a: &x 1\nb: *x # bc\nc:\n  - 10\n  - 20\n", ".c[0] = 30 | (.c[] | select(. > 15)) = .b | .a = 5", "a: &x 5\nb: *x # bc\nc:\n  - *x # bc\n  - *x # bc\n", "{\"a\":5,\"b\":5,\"c\":[5,5]}\n"),
        ("a: &x 1\nb: *x # bc\ni: 1\nc:\n  - 10\n  - 20\n", ".c[.i] = .b | .a = 5", "a: &x 5\nb: *x # bc\ni: 1\nc:\n  - 10\n  - *x # bc\n", "{\"a\":5,\"b\":5,\"i\":1,\"c\":[10,5]}\n"),
        ("a: &x 1\nb: *x # bc\ni: -1\nc:\n  - 10\n  - 20\n", ".c[.i] = .b | .a = 5", "a: &x 5\nb: *x # bc\ni: -1\nc:\n  - 10\n  - *x # bc\n", "{\"a\":5,\"b\":5,\"i\":-1,\"c\":[10,5]}\n"),
        ("a: &x 1\nb: *x # bc\nk: q\nc:\n  p: 1\n  q: 2\n", ".c[.k] = .b | .a = 5", "a: &x 5\nb: *x # bc\nk: q\nc:\n  p: 1\n  q: *x # bc\n", "{\"a\":5,\"b\":5,\"k\":\"q\",\"c\":{\"p\":1,\"q\":5}}\n"),
        ("a: &x 1\nb: *x # bc\nk: c\nc: 0\n", ".[.k] = .b | .a = 5", "a: &x 5\nb: *x # bc\nk: c\nc: *x # bc\n", "{\"a\":5,\"b\":5,\"k\":\"c\",\"c\":5}\n"),
        ("a: &x 1\nc: [*x, *x]\ni: []\n", ".c[.i[]] = 1", "a: &x 1\nc: [1, 1]\ni: []\n", "{\"a\":1,\"c\":[1,1],\"i\":[]}\n"),
        ("a: &x 1\nb: *x\nc: [10, 20]\ni: []\n", ".c[.i[]] = .b | .a = 5", "a: &x 5\nb: *x\nc: [*x, *x]\ni: []\n", "{\"a\":5,\"b\":5,\"c\":[5,5],\"i\":[]}\n"),
        ("c: [10, 20]\na: &x 1\nb: *x\n", "(.c[] | select(. > 15)) = .b | .a = 5", "c: [10, 5]\na: &x 5\nb: *x\n", "{\"c\":[10,5],\"a\":5,\"b\":5}\n"),
        ("a: &x 1\nb: *x\nc: [10, 20]\n", "(.c[] | select(. > 15)) = .b | del(.a)", "b: 1\nc: [10, 1]\n", "{\"b\":1,\"c\":[10,1]}\n"),
    ];
    check_rows(rows)?;
    #[rustfmt::skip]
    check_sound_rt(&[
        ("a: &x 1\nb: *x\nc:\n  p: 1\n  p: 2\n", "(.c[] | select(. > 1)) = .b", None),
        ("a: &x 1\nb: *x\nk: p\nc:\n  p: 1\n  p: 2\n", ".c[.k] = .b", None),
        ("a: &x 1\nb: *x\nk: p\nc:\n  p: null\n  p: null\n", ".c[.k] += .b", None),
        ("a: &x 1\nb: *x\nc:\n  - \"0x1\": 0\n", ".c[][0x1] = .b", Some("{\"a\":1,\"b\":1,\"c\":[{\"0x1\":1}]}\n")),
        ("a: &x 1\nb: *x\nk: p\nc: null\n", ".c[.k] = .b", Some("{\"a\":1,\"b\":1,\"k\":\"p\",\"c\":{\"p\":1}}\n")),
        ("a: &x 1\nb: *x\nbase: &base\n  m: 2\nc:\n  <<: *base\n  p: 2\n", "(.c[] | select(. == 2)) = .b", Some("{\"a\":1,\"b\":1,\"base\":{\"m\":1},\"c\":{\"m\":1,\"p\":1}}\n")),
        ("a: &x 1\nb: *x\nk: p\nbase: &base\n  m: 2\nc:\n  <<: *base\n  p: 2\n", ".c[.k] = .b", Some("{\"a\":1,\"b\":1,\"k\":\"p\",\"base\":{\"m\":2},\"c\":{\"m\":2,\"p\":1}}\n")),
        ("a: &x 1\nb: *x\nc: [10, 20]\n", "(.c[] | select((. = 99) == 99)) = .b", Some("{\"a\":1,\"b\":1,\"c\":[1,1]}\n")),
        ("a: &x 1\nb: *x # bc\nc:\n  p: 1\n  q: 2\n", "(.c[] | select(key == \"q\")) = .b", Some("{\"a\":1,\"b\":1,\"c\":{\"p\":1,\"q\":1}}\n")),
    ])?;
    for (i, f) in [
        (
            "a: &x 1\nb: *x\nc: [1, 2]\n",
            "(.c[] | select(error(\"boom\"))) = .b",
        ),
        ("a: &x 1\nb: *x\nk: foo\nc: [1, 2]\n", ".c[.k] = .b"),
    ] {
        assert_eq!(run_yq_stdin(f, i, &[])?.1, 1, "error {f}");
    }
    Ok(())
}
