//! #4380: `--eval-all` (`yq ea`) keeps comments, anchors, quoting and flow style through
//! `sort_keys`, `with` and a navigation by fields in front of a write. Every `want` is captured
//! from pinned `yq` v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

const D2: &str = "# head0\nz: 1 # zc\nm: {q: 2, p: 1} # mc\na: &x [2, 1]\nb: *x\n---\n# head1\nm: {p: 9, o: \"s\"}\nc: 'y'\n";
const F0: &str = "# head0\nm:\n  # before\n  q: 2 # qc\n  p: 1\nk: \"v\"\n";
const F1: &str = "# head1\nm: {r: 3, p: '8'} # f1\n";
const MISS: &str =
    "n: 1 # a\n---\nm: {p: 1} # b\n---\n# h\nn: 3\n---\nm: null\n---\nm: {}\n---\n# only\n";

type Row = (
    &'static [&'static str],
    &'static [&'static str],
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (&[D2], &[], "sort_keys(.)", "# head0\na: &x [2, 1]\nb: *x\nm: {q: 2, p: 1} # mc\nz: 1 # zc\n---\nc: 'y'\n# head1\nm: {p: 9, o: \"s\"}\n"),
    (&[D2], &[], "sort_keys(..)", "# head0\na: &x [2, 1]\nb: *x\nm: {p: 1, q: 2} # mc\nz: 1 # zc\n---\nc: 'y'\n# head1\nm: {o: \"s\", p: 9}\n"),
    (&[D2], &[], "sort_keys(.m)", "# head0\nz: 1 # zc\nm: {p: 1, q: 2} # mc\na: &x [2, 1]\nb: *x\n---\n# head1\nm: {o: \"s\", p: 9}\nc: 'y'\n"),
    (&[D2], &[], "with(.m; .p = 3)", "# head0\nz: 1 # zc\nm: {q: 2, p: 3} # mc\na: &x [2, 1]\nb: *x\n---\n# head1\nm: {p: 3, o: \"s\"}\nc: 'y'\n"),
    (&[D2], &[], "with(.m; del(.p))", "# head0\nz: 1 # zc\nm: {q: 2} # mc\na: &x [2, 1]\nb: *x\n---\n# head1\nm: {o: \"s\"}\nc: 'y'\n"),
    (&[D2], &[], "with(.m; .p |= . + 1 | .q = \"n\")", "# head0\nz: 1 # zc\nm: {q: n, p: 2} # mc\na: &x [2, 1]\nb: *x\n---\n# head1\nm: {p: 10, o: \"s\", q: n}\nc: 'y'\n"),
    (&[D2], &[], "sort_keys(.) | .n = 1", "# head0\na: &x [2, 1]\nb: *x\nm: {q: 2, p: 1} # mc\nz: 1 # zc\nn: 1\n---\nc: 'y'\n# head1\nm: {p: 9, o: \"s\"}\nn: 1\n"),
    (&[F0, F1], &[], "sort_keys(.)", "# head0\nk: \"v\"\nm:\n  # before\n  q: 2 # qc\n  p: 1\n---\n# head1\nm: {r: 3, p: '8'} # f1\n"),
    (&[F0, F1], &[], "sort_keys(..)", "# head0\nk: \"v\"\nm:\n  p: 1\n  # before\n  q: 2 # qc\n---\n# head1\nm: {p: '8', r: 3} # f1\n"),
    (&[F0, F1], &[], "sort_keys(.m) | .n = 1", "# head0\nm:\n  p: 1\n  # before\n  q: 2 # qc\nk: \"v\"\nn: 1\n---\n# head1\nm: {p: '8', r: 3} # f1\nn: 1\n"),
    (&[F0, F1], &[], "with(.m; .p = 3)", "# head0\nm:\n  # before\n  q: 2 # qc\n  p: 3\nk: \"v\"\n---\n# head1\nm: {r: 3, p: 3} # f1\n"),
    (&[F0, F1], &[], "with(.m; sort_keys(.))", "# head0\nm:\n  p: 1\n  # before\n  q: 2 # qc\nk: \"v\"\n---\n# head1\nm: {p: '8', r: 3} # f1\n"),
    (&[F0, F1], &[], ".m | .p = 5", "# before\nq: 2 # qc\np: 5\n---\n{r: 3, p: 5} # f1\n"),
    (&[F0, F1], &[], ".m | .p |= . + 1", "# before\nq: 2 # qc\np: 2\n---\n{r: 3, p: '81'} # f1\n"),
    (&[F0, F1], &[], ".m | .p += 1 | .q = 1", "# before\nq: 1 # qc\np: 2\n---\n{r: 3, p: '81', q: 1} # f1\n"),
    (&[F0, F1], &[], ".m | del(.p)", "# before\nq: 2 # qc\n---\n{r: 3} # f1\n"),
    (&[F0, F1], &[], ".m | sort_keys(.)", "p: 1\n# before\nq: 2 # qc\n---\n{p: '8', r: 3} # f1\n"),
    (&[F0, F1], &[], "select(fi == 1) | .m | .p = 5", "{r: 3, p: 5} # f1\n"),
    (&[F0, F1], &[], "select(fi == 1) | sort_keys(.)", "# head1\nm: {r: 3, p: '8'} # f1\n"),
    (&[F0, F1], &[], ".m | .p = 5 | .p", "5\n---\n5\n"),
    (&[F0, F1], &["-o=json", "-I=0"], ".m | .p = 5", "{\"q\":2,\"p\":5}\n{\"r\":3,\"p\":5}\n"),
    (&[F0, F1], &["-o=json", "-I=0"], "sort_keys(..)", "{\"k\":\"v\",\"m\":{\"p\":1,\"q\":2}}\n{\"m\":{\"p\":\"8\",\"r\":3}}\n"),
    (&[MISS], &[], ".m | .p = 5", "p: 5\n---\n{p: 5} # b\n---\np: 5\n---\np: 5\n---\np: 5\n---\np: 5\n"),
    (&[MISS], &[], ".m | del(.p)", "null\n---\n{} # b\n---\nnull\n---\nnull\n---\n{}\n---\nnull\n"),
    (&[MISS], &[], "sort_keys(.m)", "n: 1 # a\n---\nm: {p: 1} # b\n---\n# h\nn: 3\n---\nm: null\n---\nm: {}\n# only\n---\n\n"),
];

#[rustfmt::skip]
const INPLACE_ROWS: &[(&str, &str, &str)] = &[
    (D2, "sort_keys(..)", "# head0\na: &x [2, 1]\nb: *x\nm: {p: 1, q: 2} # mc\nz: 1 # zc\n---\nc: 'y'\n# head1\nm: {o: \"s\", p: 9}\n"),
    (D2, "with(.m; .p = 3)", "# head0\nz: 1 # zc\nm: {q: 2, p: 3} # mc\na: &x [2, 1]\nb: *x\n---\n# head1\nm: {p: 3, o: \"s\"}\nc: 'y'\n"),
    (MISS, ".m | .p = 5", "p: 5\n---\n{p: 5} # b\n---\np: 5\n---\np: 5\n---\np: 5\n---\np: 5\n"),
];

fn file(content: &str) -> Result<NamedTempFile> {
    let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
    file.write_all(content.as_bytes())?;
    Ok(file)
}

#[test]
fn eval_all_sort_keys_with_and_navigation_keep_presentation_4380() -> Result<()> {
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
    Ok(())
}
