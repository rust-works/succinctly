//! #7245: `succinctly yq -o hcl`, the first slice. The answers were captured from yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// (filter, input, yq's stdout).
const ROWS: &[(&str, &str, &str)] = &[
    (".", "a: 1\nb: [x, y]\nc: {d: e}\nf:\n  g: h\nl: \"x y\"\nm: 'q\"z ${v} 100%{d} $5'\nn: >\n  folded\no: |-\n  lit\np: a.b-c\nq: 2001-12-14\nr: \"l1\\nl2\\t\\r\\\\ é日本 \\U0001F600 \\u200b\"\n", "a = 1\nb = [\"x\", \"y\"]\nc = {\n  d = \"e\"\n}\nf {\n  g = h\n}\nl = \"x y\"\nm = \"q\\\"z $${v} 100%%{d} $5\"\nn = \"folded\\n\"\no = lit\np = a.b-c\nq = \"2001-12-14\"\nr = \"l1\\nl2\\t\\r\\\\ é日本 😀 \\u200b\"\n"),
    (".", "a: 1.0\nb: 1e3\nc: -5\nd: -0.0\ne: 1.5e20\nf: 1e-7\ng: +5\nh: .5\ni: 123456789.123456789\nj: ~\nk:\nl: true\nm: false\nn: []\no: {}\np: [{}, null]\nq: -82315326138058.62\n", "a = 1\nb = 1000\nc = -5\nd = -0\ne = 150000000000000000000\nf = 0.0000001\ng = 5\nh = 0.5\ni = 123456789.12345679\nj = null\nk = null\nl = true\nm = false\nn = []\no = {}\np = [{}, null]\nq = -82315326138058.62\n"),
    (".", "a: [{x: 1}, {y: {z: [1, {w: 2}]}}]\nb: [[{x: 1}], {y: 2}]\nc:\n  - 1\n  - q: \"${z}\"\n    \"p r\": 2\n", "a = [{\n  x = 1\n  }, {\n  y = {\n    z = [1, {\n      w = 2\n    }]\n  }\n}]\nb = [[{\n  x = 1\n  }], {\n  y = 2\n}]\nc = [1, {\n  \"p r\" = 2\n  q = \"$${z}\"\n}]\n"),
    (".", "a:\n  b:\n    c:\n      d: 1\ne:\n  \"x y\": {f: 1}\ng:\n  h: {}\ni:\n  j:\n    f: 1\n  k: &x 2\n---\nl:\n  m:\n    f: 1\n  n:\n    h: 1\n", "a \"b\" \"c\" {\n  d = 1\n}\ne \"x y\" {\n  f = 1\n}\ng \"h\" {\n}\ni {\n  j {\n    f = 1\n  }\n  k = 2\n}\nl {\n  m {\n    f = 1\n  }\n  n {\n    h = 1\n  }\n}\n"),
    (".", "# header\na: 1 # line\nb:\n  - x\n  # in a list\n  - y: 1\n", "a = 1\nb = [\"x\", {\n  y = 1\n}]\n"),
    (".a[] | .b", "a: [{b: {c: 1}}, {b: {d: x}}, {b: \"x y\"}, {b: 0x10}, {b: ~}, {c: 1}]\n", "c = 1\nd = x\nx y\n0x10\n~\nnull\n"),
    (".a", "a: [1]\n", ""),
    (".[0]", "# c\n- a: 1\n", "a = 1\n"),
    (".", "---\n# h\n\nb: 2\n", "b = 2\n"),
];

/// Not written yet, or written by yq as HCL that does not read back or holds another value.
#[rustfmt::skip]
const REFUSED: &[&str] = &[
    "a: hello world", "a: \"${x}\"", "a: \"x  = y\"", "a: \"e\\u0301\"", "a: 0x10",
    "a: 9223372036854775808", "a: .inf", "a: True", "x y: 1", "1: 2", "a: {for: 1}", "a: 1\na: 2",
    "a: 1\n# c\nb: 2", "a: &x {b: 1}\nc: *x", "a: !!str 1", "a: &x {b: 1}\nc:\n  <<: *x",
    "a:\n  b:\n    c:\n      d:\n        e: 1\n      f:\n        g: 1",
];

#[test]
fn hcl_output_matches_yq_7245() -> Result<()> {
    for &(filter, input, want) in ROWS {
        let got = run_yq_stdin(filter, input, &["-o", "hcl"])?;
        let code = i32::from(want.is_empty());
        assert_eq!(got, (want.to_string(), code), "{filter} over {input:?}");
    }
    // yq's JSON decoder gives its nodes no style: strings are expressions and `{}` is a block.
    let input = r#"{"a":"x","b":{"c":{"d":1.50}},"e":[1.0,"q r"],"f":{},"g":-0.0,"h":1e3,"i":{"j":1,"k":{}}}"#;
    let want = "a = x\nb \"c\" {\n  d = 1.5\n}\ne = [1, \"q r\"]\nf {\n}\ng = 0\nh = 1000\ni {\n  j = 1\n  k {\n  }\n}\n";
    let got = run_yq_stdin(".", input, &["-e", "-p", "json", "-o", "h"])?;
    assert_eq!(got, (want.to_string(), 0));
    Ok(())
}

#[test]
fn hcl_output_refuses_what_it_does_not_write_7245() -> Result<()> {
    let none: &[&str] = &[];
    let nodes = REFUSED.iter().map(|&input| (".", input, none));
    let more = [
        (".b", "a: &x {c: 1}\nb: *x", none),
        (".x[]", "x:\n  # one\n  - a: 1\n  # two\n  - b: 2", none),
        (".", r#"{"a":"true"}"#, &["-p", "json"][..]),
        (".", r#"{"a":4611686018427387904.0}"#, &["-p", "json"][..]),
    ];
    for (filter, input, args) in nodes.chain(more) {
        let args = [&["-o", "hcl"][..], args].concat();
        let (out, err, code) = run_yq_stdin_with_stderr(filter, input, &args)?;
        assert_eq!((out.as_str(), code), ("", 1), "{input:?}: {err}");
        assert!(err.contains("failed to encode HCL"), "{input:?}: {err}");
    }
    // The flags and filters that lose the style of the nodes.
    #[rustfmt::skip]
    let runs = [(".a = 2", "-r"), ("{\"b\": .a}", "-r"), (".", "-P"), (".", "--eval-all"), (".", "-p=toml")];
    for (filter, flag) in runs {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "a = 1", &["-o", "hcl", flag])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter} {flag}: {err}");
        assert!(
            err.contains("-o hcl supports only"),
            "{filter} {flag}: {err}"
        );
    }
    Ok(())
}
