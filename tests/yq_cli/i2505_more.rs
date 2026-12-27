//! #2505: negative indices in later chain stages, iterated targets (`.c[] = .b`, `.[] = .b`),
//! and alias copy chains. Captured live from yq v4.53.3; ADR-0018 rule 4(a) expands invalid `*x`.

use anyhow::Result;

use crate::run_yq_stdin;

fn check_rows(rows: &[(&str, &str, &str)]) -> Result<()> {
    for &(input, filter, expected) in rows {
        let (output, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((output.as_str(), code), (expected, 0), "{filter}");
        let (plain, code) = run_yq_stdin(filter, input, &["-o=json", "-I=0"])?;
        assert_eq!(code, 0, "-o=json {filter}");
        let (rt, code) = run_yq_stdin(".", &output, &["-o=json", "-I=0"])?;
        assert_eq!((rt.as_str(), code), (plain.as_str(), 0), "rt {filter}");
    }
    Ok(())
}

/// Negative indices in later chain stages (including root arrays, aliases, and `<<` merges).
#[test]
fn test_negative_index_in_later_chain_stages_2505() -> Result<()> {
    const P: &str = "a:\n  - \"first\" # c0\n  - 2\n";
    const P2: &str = "a:\n  - \"first\" # c0\n  - \"second\" # c1\n";
    const AL: &str = "x: &x 1\na: [*x, 2]\n";
    const ARR: &str = "a: &arr\n  - \"1\" # c0\nb: *arr\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        (P, ".a += [\"z\"] | .a[-1] = .a[0]", "a:\n  - \"first\" # c0\n  - 2\n  - \"first\" # c0\n"),
        (P2, ".a += [\"z\"] | .c = .a[-2]", "a:\n  - \"first\" # c0\n  - \"second\" # c1\n  - z\nc: \"second\" # c1\n"),
        ("a:\n  - \"first\" # c0\n  - \"second\" # c1\n  - 3\n", "del(.a[0]) | .a[-1] = .a[0]", "a:\n  - \"second\" # c1\n  - \"second\" # c1\n"),
        (P2, ".b = .a | .c = .b[-1]", "a:\n  - \"first\" # c0\n  - \"second\" # c1\nb:\n  - \"first\" # c0\n  - \"second\" # c1\nc: \"second\" # c1\n"),
        ("- \"first\" # c0\n- 2\n", ".[-1] = .[0]", "- \"first\" # c0\n- \"first\" # c0\n"),
        ("- &x \"first\" # c0\n- *x\n- 2\n", ". += [\"z\"] | .[-1] = .[0]", "- &x \"first\" # c0\n- *x\n- 2\n- \"first\" # c0\n"),
        ("a: 1\n", ".c = .[-1]?", "a: 1\nc: null\n"),
        (AL, ".a += [\"z\"] | .a[-1] = .a[0]", "x: &x 1\na: [*x, 2, *x]\n"),
        ("x: &x 1\ny: &y 2\na: [0, *x, *y]\n", "del(.a[0]) | .a[-1] = .a[0]", "x: &x 1\ny: &y 2\na: [*x, *x]\n"),
        (AL, ".a[2] = 9 | .a[-1] = .a[0]", "x: &x 1\na: [*x, 2, *x]\n"),
        (AL, ".a[2] = 9 | .c = .a[-3] | .a[3] = 8", "x: &x 1\na: [*x, 2, 9, 8]\nc: *x\n"),
        ("x: &x 1\na: [2, *x]\n", ".b = .a | .c = .b[-1]", "x: &x 1\na: [2, *x]\nb: [2, *x]\nc: *x\n"),
        ("- &x 1\n- *x\n- 2\n", ". += [\"z\"] | .[-1] = .[1]", "- &x 1\n- *x\n- 2\n- *x\n"),
        (ARR, ".a[1] = \"1\" | .d = .b[-1]", "a: &arr\n  - \"1\" # c0\n  - \"1\"\nb: *arr\nd: \"1\"\n"),
        (ARR, ".b[1] = \"1\" | .d = .a[-1]", "a: &arr\n  - \"1\" # c0\n  - \"1\"\nb: *arr\nd: \"1\"\n"),
        (ARR, ".c = .b | .c[1] = \"1\" | .d = .a[-1]", "a: &arr\n  - \"1\" # c0\n  - \"1\"\nb: *arr\nc: *arr\nd: \"1\"\n"),
        (ARR, ".c = .b | .e = .c | .e[1] = \"1\" | .d = .a[-1]", "a: &arr\n  - \"1\" # c0\n  - \"1\"\nb: *arr\nc: *arr\ne: *arr\nd: \"1\"\n"),
        ("a: &arr [1]\nb: *arr\n", ".a += [1] | .d = .b[-1]", "a: &arr [1, 1]\nb: *arr\nd: 1\n"),
        ("a: &x 1\nbase: &base\n  arr: [*x]\nm:\n  <<: *base\n", ".m.arr[1] = 1 | .d = .base.arr[-1]", "a: &x 1\nbase: &base\n  arr: [*x, 1]\nm:\n  !!merge <<: *base\nd: 1\n"),
        ("base: &base\n  arr:\n    - \"1\" # c0\nm:\n  <<: *base\n", ".m.arr[1] = \"1\" | .d = .base.arr[-1]", "base: &base\n  arr:\n    - \"1\" # c0\n    - \"1\"\nm:\n  !!merge <<: *base\nd: \"1\"\n"),
    ];
    check_rows(rows)
}

/// Iterated targets, overwrite clearing, self-mutating RHS, alias copy chains, and rule 4(a).
#[test]
fn test_iterated_targets_and_alias_copy_chains_2505() -> Result<()> {
    const BSEQ: &str = "a: &x 1\nb: *x # bc\nc:\n  - - 10\n    - 20\n  - - 30\n    - 40\n";
    const C2: &str = "a: &x 1\nb: *x\nc: [10, 20]\n";
    #[rustfmt::skip]
    let rows: &[(&str, &str, &str)] = &[
        ("a: &x 1\nb: *x # bc\nc:\n  p: 10\n  q: 20\n", ".c[] = .b", "a: &x 1\nb: *x # bc\nc:\n  p: *x # bc\n  q: *x # bc\n"),
        ("a: &x 1\nb: *x # bc\nc:\n  - 10\n  - 20\n", ".c[] = .b", "a: &x 1\nb: *x # bc\nc:\n  - *x # bc\n  - *x # bc\n"),
        ("a: &x 1\nb: [*x]\nc:\n  - 1\n  - 2\n", ".c[] = .b", "a: &x 1\nb: [*x]\nc:\n  - [*x]\n  - [*x]\n"),
        ("a: &x 1\nb: *x\nc: [1, 2]\n", ".c[] = [.b]", "a: &x 1\nb: *x\nc: [[*x], [*x]]\n"),
        ("a: &x 1\nb: *x # bc\nc:\n  - k: 1\n  - k: 2\n", ".c[].k = .b", "a: &x 1\nb: *x # bc\nc:\n  - k: *x # bc\n  - k: *x # bc\n"),
        (BSEQ, ".c[][0] = .b", "a: &x 1\nb: *x # bc\nc:\n  - - *x # bc\n    - 20\n  - - *x # bc\n    - 40\n"),
        (BSEQ, ".c[][-1] = .b", "a: &x 1\nb: *x # bc\nc:\n  - - 10\n    - *x # bc\n  - - 30\n    - *x # bc\n"),
        ("b: \"hi\" # bc\nc:\n  - \"0\": 1\n  - \"0\": 2\n", ".c[][0] = .b", "b: \"hi\" # bc\nc:\n  - \"0\": \"hi\" # bc\n  - \"0\": \"hi\" # bc\n"),
        ("b: \"hi\" # bc\nc:\n  p: 1\n  q: 'old' # qc\n", ".c[] = .b", "b: \"hi\" # bc\nc:\n  p: \"hi\" # bc\n  q: 'hi' # bc\n"),
        ("b: \"hi\" # bc\nc:\n  - 10\n  - 20\n", "(.c[], 1) = .b", "b: \"hi\" # bc\nc:\n  - \"hi\" # bc\n  - \"hi\" # bc\n"),
        ("a: &x 1\nb: *x # bc\nc:\n  - 10\n  - 20\nd: 3\n", "(.c[], .d) = .b", "a: &x 1\nb: *x # bc\nc:\n  - *x # bc\n  - *x # bc\nd: *x # bc\n"),
        (C2, ".c[]? = .b", "a: &x 1\nb: *x\nc: [*x, *x]\n"),
        ("a: &x 1\nb: *x\nc: []\n", ".c[] = .b", "a: &x 1\nb: *x\nc: []\n"),
        ("b: \"hi\" # bc\nc: 5\n", ".c[] = .b", "b: \"hi\" # bc\nc: 5\n"),
        ("b: [1] # t\nc:\n  - 10\n  - 20\n", ".c[] = .b | .b = 5", "b: 5 # t\nc:\n  - [1] # t\n  - [1] # t\n"),
        (C2, ".c[] = .b | .c[] = 1", "a: &x 1\nb: *x\nc: [1, 1]\n"),
        (C2, ".c[] = .b | (.c[0], .c[1]) = 1", "a: &x 1\nb: *x\nc: [1, 1]\n"),
        ("a: &x 1\nc: [*x, *x]\n", ".c[] = 1 | .d = .c[0]", "a: &x 1\nc: [1, 1]\nd: 1\n"),
        (C2, ".c[] = .b | .c[] = (.a + 0)", "a: &x 1\nb: *x\nc: [1, 1]\n"),
        (C2, ".c[] = .b | .c[] = (.a | select(false))", "a: &x 1\nb: *x\nc: [*x, *x]\n"),
        ("a: &x 1\nb: *x\nc: 3\n", ".[] = .a", "a: &x 1\nb: 1\nc: 1\n"),
        ("a: &x 1\nb: [1]\nc: [[*x], [*x]]\n", ".c[] = .b", "a: &x 1\nb: [1]\nc: [[1], [1]]\n"),
        ("a: &x 1\nc: [*x, *x]\n", ".c[] = .nope", "a: &x 1\nc: [*x, *x]\n"),
        ("x: &x 1\nm:\n  a: {k: *x}\n  b: 1\n", ".m[] = .m.a.k?", "x: &x 1\nm:\n  a: *x\n  b: 1\n"),
        ("m:\n  a: {k: \"hi\" # kc\n  }\n  b: \"hi\"\n", ".m[] = .m.a.k?", "m:\n  a: \"hi\" # kc\n  b: \"hi\"\n"),
        ("b: 7\nc: [5]\n", ".c[][-1]? = .b", "b: 7\nc: [5]\n"),
        ("a: &x 1\nb: *x\nd: 1\n", ".c += .b | .d |= . + 1 | .b = 9", "a: &x 1\nb: 9\nd: 2\nc: *x\n"),
        ("a: &x 1\nr: *x\nb: 7\nc: [1, 2]\n", "(.c[] | select(. > 1)) = .b | .d = 1", "a: &x 1\nr: *x\nb: 7\nc: [1, 7]\nd: 1\n"),
        ("b: 7\nc:\n  p: 1\n  p: 2\n", ".c[] = .b", "b: 7\nc:\n  p: 1\n  p: 7\n"),
        ("base: &base {}\nmid: &mid\n  <<: *base\na: &x 2\nb: *x\nc:\n  <<: *mid\n  m: 3\n", ".c[] = .b", "base: &base {}\nmid: &mid\n  !!merge <<: *base\na: &x 2\nb: *x\nc:\n  !!merge <<: *mid\n  m: *x\n"),
        ("base: &base {}\nmid: &mid\n  <<: *base\nb: {} # bc\nc:\n  <<: *mid\n  m: 3\n", ".d = 1 | .c[] = .b", "base: &base {}\nmid: &mid\n  !!merge <<: *base\nb: {} # bc\nc:\n  !!merge <<: *mid\n  m: {} # bc\nd: 1\n"),
        ("a: &x 1\nb: *x\n", ".c = .b | .a = 5", "a: &x 5\nb: *x\nc: *x\n"),
        ("a: &x 1\nb: *x\n", ".c = .b | .d = .c | .a = 5", "a: &x 5\nb: *x\nc: *x\nd: *x\n"),
        (C2, ".c[] = .b | .a = 5", "a: &x 5\nb: *x\nc: [*x, *x]\n"),
        ("a: &x 1\nb: *x\nc: 3\n", ".[] = .b", "a: 1\nb: 1\nc: 1\n"),
        ("c: [1, 2]\na: &x 1\nb: *x\n", ".c[] = .b", "c: [1, 1]\na: &x 1\nb: *x\n"),
        (C2, ".c[] = .b | del(.a)", "b: 1\nc: [1, 1]\n"),
    ];
    check_rows(rows)
}
