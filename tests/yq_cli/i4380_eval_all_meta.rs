//! #4380: `--eval-all` metadata writes, validation, and errors (verified live vs `yq` v4.53.3).

use crate::{run_yq_files, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::io::Write;

const DOC2: &str = "b: 2 # c1\n---\nb: 3 # c2\n";
const SCALARS: &str = "5\n---\n6\n";
const LIST2: &str = "a:\n  - c: 1 # keep\n---\na:\n  - c: 2 # keep2\n";
const ONE_D: &str = "a:\n  - c: 1 # one\n  - c: 2\n    d: y\n";
const S_REF: &str = "a: 1 # k\nb: double\nc: hi\n";
const J: &[&str] = &["-o=json", "-I=0"];

type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    std::result::Result<&'static str, &'static str>,
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (DOC2, &[], ".b style = \"double\"", Ok("b: \"2\" # c1\n---\nb: \"3\" # c2\n")),
    (DOC2, &[], ".b line_comment = \"hi\"", Ok("b: 2 # hi\n---\nb: 3 # hi\n")),
    (DOC2, &[], ".b head_comment = \"h\"", Ok("b: 2 # c1\n# h\n---\nb: 3 # c2\n# h\n")),
    (DOC2, &[], ".b comments = \"\"", Ok("b: 2\n---\nb: 3\n")),
    (DOC2, &[], ".b anchor = \"mya\"", Ok("b: &mya 2 # c1\n---\nb: &mya 3 # c2\n")),
    ("a: &x 1 # c1\nb: *x\n", &[], ".b anchor = \"a\nb\"", Ok("a: &x 1 # c1\nb: *x\n")),
    ("a: &x 2\nb: 2 # c1\n", &[], ".b alias = \"x\"", Ok("a: &x 2\nb: *x # c1\n")),
    (DOC2, &[], ".b tag = \"!!str\"", Ok("b: \"2\" # c1\n---\nb: \"3\" # c2\n")),
    (DOC2, J, ".b tag = \"!!str\"", Ok("{\"b\":\"2\"}\n{\"b\":\"3\"}\n")),
    (DOC2, &[], ".b line_comment |= . + \"-s\"", Ok("b: 2 # 2-s\n---\nb: 3 # 3-s\n")),
    (S_REF, &[], ".a line_comment = .c", Ok("a: 1 # hi\nb: double\nc: hi\n")),
    (S_REF, &[], ".a line_comment = \"hi\" | .a style = \"double\"", Ok("a: \"1\" # hi\nb: double\nc: hi\n")),
    (LIST2, &[], ".a[] | .c line_comment = \"hi\"", Ok("c: 1 # hi\n---\nc: 2 # hi\n")),
    (LIST2, &["--doc", "0"], ".a[] | .c line_comment = \"hi\"", Ok("c: 1 # hi\n")),
    ("a: &x\n  - c: 1\nb: *x\n", &[], ".a[] | .c line_comment = \"\"", Ok("c: 1\n")),
    ("a: []\n", &[], ".a[] | .c line_comment = \"hi\"", Ok("")),
    ("b: double\n---\nb: bogus\n", J, ".b style = .b", Ok("{\"b\":\"double\"}\n{\"b\":\"bogus\"}\n")),
    ("b: {}\n---\nb: 1\n", J, ".b style = .b", Ok("{\"b\":{}}\n{\"b\":1}\n")),
    ("b: {}\n---\nb: {}\n", J, ".b style |= .", Ok("{\"b\":{}}\n{\"b\":{}}\n")),
    (DOC2, J, ".b style = .z", Ok("{\"b\":2}\n{\"b\":3}\n")),
    (DOC2, J, ".b style = []", Ok("{\"b\":2}\n{\"b\":3}\n")),
    (DOC2, J, ".b style = {\"a\": 1}", Ok("{\"b\":2}\n{\"b\":3}\n")),
    (SCALARS, &[], ".b line_comment |= error(\"x\")", Ok(SCALARS)),
    (SCALARS, &[], ".b anchor = \"a\nb\"", Ok(SCALARS)),
    (DOC2, J, ".b anchor = \"a\nb\"", Ok("{\"b\":2}\n{\"b\":3}\n")),
    (DOC2, J, ".b style = \"lit\"", Err("unknown style lit")),
    (DOC2, &[], "(.b style = \"lit\"), .", Err("unknown style lit")),
    (DOC2, &[], ".b style = 5", Err("unknown style 5")),
    (DOC2, &[], ".b style = {}", Err("unknown style {}")),
    (DOC2, &[], ".b style = ({} | .)", Err("unknown style {}")),
    (DOC2, &[], ".b style |= {}", Err("unknown style {}")),
    ("b: double\n---\nb: bogus\n", &[], ".b style |= .", Err("unknown style bogus")),
    (DOC2, &[], ".z[] | .b style = \"lit\"", Err("unknown style lit")),
    (DOC2, &[], ".z[] | .b style = (1 - \"a\")", Err("cannot be added")),
    ("a: 1\n---\nb: 2\n", &[], ".b anchor = \"a\nb\"", Err("anchor value must contain valid characters only")),
    (DOC2, &[], ".b alias = \"a\nb\"", Err("alias value must contain valid characters only")),
    (LIST2, &[], ".a[] | .c style = \"lit\"", Err("unknown style lit")),
    (ONE_D, &[], ".a[] | .c line_comment |= error(\"x\")", Err("Error: x")),
    (ONE_D, &[], ".a[] | .c = 1 | select(.c == 9) | .d line_comment = error(\"x\")", Err("Error: x")),
    (ONE_D, &[], ".a[] | .c |= . - \"x\" | .d line_comment = error(\"x\")", Err("cannot be added")),
    (DOC2, J, ".b line_comment |= error(\"x\")", Err("Error: x")),
    (DOC2, &[], ".b line_comment |= (select(. == 3) | error(.))", Err("Error: aborted")),
    ("r: [1]\n", &[], ".r.x line_comment |= error(\"x\")", Err("cannot index array")),
    (SCALARS, &[], ".b line_comment = (.b | error(.))", Err("Error: aborted")),
];

#[rustfmt::skip]
const INPLACE_ROWS: &[(&str, &str, Option<&str>)] = &[
    (DOC2, ".b line_comment = \"hi\"", Some("b: 2 # hi\n---\nb: 3 # hi\n")),
    (LIST2, ".a[] | .c line_comment = \"hi\"", Some("c: 1 # hi\n---\nc: 2 # hi\n")),
    (DOC2, ".b anchor = \"a\nb\"", None),
    (DOC2, ".b line_comment |= error(\"x\")", None),
];

#[test]
#[rustfmt::skip]
fn eval_all_meta_writes_validation_and_errors_4380() -> Result<()> {
    for &(inp, extra, f, want) in ROWS {
        let flags: Vec<&str> = std::iter::once("ea").chain(extra.iter().copied()).collect();
        let (out, err, code) = run_yq_stdin_with_stderr(f, inp, &flags)?;
        match want {
            Ok(w) => assert_eq!((out.as_str(), code), (w, 0), "`ea {f}`: {err}"),
            Err(sub) => {
                assert_eq!((out.as_str(), code != 0), ("", true), "`ea {f}`: {err}");
                assert!(err.to_lowercase().contains(&sub.to_lowercase()), "`ea {f}`: {err}");
            }
        }
    }
    for &(inp, f, want) in INPLACE_ROWS {
        let mut tmp = tempfile::Builder::new().suffix(".yaml").tempfile()?;
        tmp.write_all(inp.as_bytes())?;
        let (out, err, code) = run_yq_files(f, &[tmp.path()], &["ea", "-i"])?;
        assert_eq!((out.as_str(), code == 0), ("", want.is_some()), "`ea -i {f}`: {err}");
        assert_eq!(std::fs::read_to_string(tmp.path())?, want.unwrap_or(inp), "`ea -i {f}`");
    }
    Ok(())
}
