//! #4380: `--eval-all` (`yq ea`) keeps comments, anchors, quoting and flow style through a pipe of
//! writes over several documents, and behind a `select` that reads the document. Every `want` is
//! captured from pinned `yq` v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

const DOC2: &str = "# head0\na: &x {p: 1, q: 'z'} # c1\nb: *x\nl: [3, 1] # lc\ns: \"hi\"\nn: 1 # nc\n---\n# head1\na: &y {p: 2} # c2\nb: *y\nl: [4, 2] # lc2\ns: 'yo'\nn: 2 # nd\n";
const F0: &str = "# head0\nkind: \"Dep\" # k\nspec:\n  # before\n  replicas: 1 # r\n  l: [1, 2]\n";
const F1: &str = "# head1\nkind: Svc\nspec: {replicas: 2, l: [\"a\", 'b']} # s\n";
const MERGE: &str = "base: &base\n  k: 1 # bk\na:\n  <<: *base\n  m: 2\n---\nbase: &base\n  k: 5\na:\n  <<: *base\n  m: 3\n";
const PLAIN: &str = "n: 1\ns: a\n---\nn: 2\ns: b\n";

type Row = (
    &'static [&'static str],
    &'static [&'static str],
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (&[DOC2], &[], ".n = 5 | .s = \"k\"", "# head0\na: &x {p: 1, q: 'z'} # c1\nb: *x\nl: [3, 1] # lc\ns: \"k\"\nn: 5 # nc\n---\n# head1\na: &y {p: 2} # c2\nb: *y\nl: [4, 2] # lc2\ns: 'k'\nn: 5 # nd\n"),
    (&[DOC2], &[], ".b.p = 5 | del(.l) | .n += 1", "# head0\na: &x {p: 5, q: 'z'} # c1\nb: *x\ns: \"hi\"\nn: 2 # nc\n---\n# head1\na: &y {p: 5} # c2\nb: *y\ns: 'yo'\nn: 3 # nd\n"),
    (&[DOC2], &[], ".n |= . + 1 | .l[0] = 7 | .l[1] = 8", "# head0\na: &x {p: 1, q: 'z'} # c1\nb: *x\nl: [7, 8] # lc\ns: \"hi\"\nn: 2 # nc\n---\n# head1\na: &y {p: 2} # c2\nb: *y\nl: [7, 8] # lc2\ns: 'yo'\nn: 3 # nd\n"),
    (&[DOC2], &[], ".n = 5 | .a", "&x {p: 1, q: 'z'} # c1\n---\n&y {p: 2} # c2\n"),
    (&[DOC2], &[], ".n line_comment = \"q\" | .s = \"k\" | .l style = \"\"", "# head0\na: &x {p: 1, q: 'z'} # c1\nb: *x\nl:\n  - 3\n  - 1\ns: \"k\" # lc\nn: 1 # q\n---\n# head1\na: &y {p: 2} # c2\nb: *y\nl:\n  - 4\n  - 2\ns: 'k' # lc2\nn: 2 # q\n"),
    (&[DOC2], &["-P"], ".n = 5 | del(.a, .b) | .s = \"k\"", "# head0\nl:\n  - 3\n  - 1\ns: k # lc\nn: 5 # nc\n---\nl:\n  - 4\n  - 2\ns: k # lc2\nn: 5 # nd\n"),
    (&[DOC2], &["-P"], ".n = 5 | .s = \"k\"", "# head0\na: &x\n  p: 1\n  q: z\nb: *x\nl: # c1\n  - 3\n  - 1\ns: k # lc\nn: 5 # nc\n---\n# head1\na: &y\n  p: 2\nb: *y\nl: # c2\n  - 4\n  - 2\ns: k # lc2\nn: 5 # nd\n"),
    (&[DOC2], &["-o=json", "-I=0"], ".n = 5 | del(.a) | del(.b)", "{\"l\":[3,1],\"s\":\"hi\",\"n\":5}\n{\"l\":[4,2],\"s\":\"yo\",\"n\":5}\n"),
    (&[DOC2], &[], "select(.n == 2) | .n = 9 | .s = \"k\"", "# head1\na: &y {p: 2} # c2\nb: *y\nl: [4, 2] # lc2\ns: 'k'\nn: 9 # nd\n"),
    (&[DOC2], &[], "select(.n > 1 and .a.p == 2) | del(.a.p)", "# head1\na: &y {} # c2\nb: *y\nl: [4, 2] # lc2\ns: 'yo'\nn: 2 # nd\n"),
    (&[DOC2], &[], "select(.n == 1) | .n |= . + 1", "# head0\na: &x {p: 1, q: 'z'} # c1\nb: *x\nl: [3, 1] # lc\ns: \"hi\"\nn: 2 # nc\n"),
    (&[DOC2], &[], "select(.zz) | .n = 9", ""),
    (&[F0, F1], &[], ".spec.replicas += 3 | .kind = \"X\"", "# head0\nkind: \"X\" # k\nspec:\n  # before\n  replicas: 4 # r\n  l: [1, 2]\n---\n# head1\nkind: X\nspec: {replicas: 5, l: [\"a\", 'b']} # s\n"),
    (&[F0, F1], &[], "select(.kind == \"Dep\") | .spec.replicas = 3", "# head0\nkind: \"Dep\" # k\nspec:\n  # before\n  replicas: 3 # r\n  l: [1, 2]\n"),
    (&[F0, F1], &[], "select(.kind == \"Dep\") | .spec.replicas = 3 | .spec", "# before\nreplicas: 3 # r\nl: [1, 2]\n"),
    (&[F0, F1], &[], "select(fi == 1) | .spec.replicas = 3 | del(.spec.l)", "# head1\nkind: Svc\nspec: {replicas: 3} # s\n"),
    (&[DOC2], &[], "del(.l, .n)", "# head0\na: &x {p: 1, q: 'z'} # c1\nb: *x\ns: \"hi\"\n---\n# head1\na: &y {p: 2} # c2\nb: *y\ns: 'yo'\n"),
    (&[F0, F1], &[], "del(.spec.l, .spec.replicas) | .n = 1", "# head0\nkind: \"Dep\" # k\nspec: {}\nn: 1\n---\n# head1\nkind: Svc\nspec: {} # s\nn: 1\n"),
    (&[MERGE], &[], ".a.m = 9 | .z = 1", "base: &base\n  k: 1 # bk\na:\n  !!merge <<: *base\n  m: 9\nz: 1\n---\nbase: &base\n  k: 5\na:\n  !!merge <<: *base\n  m: 9\nz: 1\n"),
    (&[PLAIN], &[], ".n = 5 | .s = \"k\"", "n: 5\ns: k\n---\nn: 5\ns: k\n"),
    (&[PLAIN], &[], ".n line_comment = \"q\" | .s = \"k\"", "n: 1 # q\ns: k\n---\nn: 2 # q\ns: k\n"),
];

#[rustfmt::skip]
const INPLACE_ROWS: &[(&str, &str, &str)] = &[
    (DOC2, ".n = 5 | del(.a) | .b = 1", "# head0\nb: 1\nl: [3, 1] # lc\ns: \"hi\"\nn: 5 # nc\n---\nb: 1\nl: [4, 2] # lc2\ns: 'yo'\nn: 5 # nd\n"),
    (F0, "select(.kind == \"Dep\") | .spec.replicas = 3", "# head0\nkind: \"Dep\" # k\nspec:\n  # before\n  replicas: 3 # r\n  l: [1, 2]\n"),
    (DOC2, "select(.n == 2) | .n = 9 | .s = \"k\"", "# head1\na: &y {p: 2} # c2\nb: *y\nl: [4, 2] # lc2\ns: 'k'\nn: 9 # nd\n"),
];

fn file(content: &str) -> Result<NamedTempFile> {
    let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
    file.write_all(content.as_bytes())?;
    Ok(file)
}

#[test]
fn eval_all_write_pipe_keeps_presentation_4380() -> Result<()> {
    for &(docs, extra, filter, want) in ROWS {
        let files = docs
            .iter()
            .map(|doc| file(doc))
            .collect::<Result<Vec<_>>>()?;
        let paths: Vec<_> = files.iter().map(NamedTempFile::path).collect();
        let flags = [&["ea"][..], extra].concat();
        let (out, err, code) = run_yq_files(filter, &paths, &flags)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "`ea {extra:?} {filter}`: {err}"
        );
    }
    Ok(())
}

#[test]
fn eval_all_write_pipe_in_place_and_errors_4380() -> Result<()> {
    for &(doc, filter, want) in INPLACE_ROWS {
        let target = file(doc)?;
        let (out, err, code) = run_yq_files(filter, &[target.path()], &["ea", "-i"])?;
        assert_eq!((out.as_str(), code), ("", 0), "`ea -i {filter}`: {err}");
        assert_eq!(
            std::fs::read_to_string(target.path())?,
            want,
            "`ea -i {filter}`"
        );
    }
    // A later document that raises prints nothing and leaves the file as it was.
    let doc = "a: {x: 1} # c\nn: 1\n---\na: [1]\nn: 2\n";
    let target = file(doc)?;
    for flags in [&["ea"][..], &["ea", "-i"]] {
        let (out, _, code) = run_yq_files(".n = 5 | .a.x = 2", &[target.path()], flags)?;
        assert_eq!((out.as_str(), code), ("", 1), "{flags:?}");
        assert_eq!(std::fs::read_to_string(target.path())?, doc, "{flags:?}");
    }
    Ok(())
}
