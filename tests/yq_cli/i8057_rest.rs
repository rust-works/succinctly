//! #8057: `-p=json`, `--eval-all`, and missing-key `=` inside UPDATE (oracle: yq v4.53.3).

use crate::{run_yq_file, run_yq_files, run_yq_stdin_with_stderr};
use anyhow::Result;
use std::fs::{read_to_string, write};
use tempfile::NamedTempFile;

const PJ: &[&str] = &["-p=json", "-o=json", "-I0"];
const J: &[&str] = &["-o=json", "-I0"];
const EAJ: &[&str] = &["ea", "-o=json", "-I0"];

#[test]
fn fold_targets_json_eval_all_and_missing_update_8057() -> Result<()> {
    #[rustfmt::skip]
    let rows: &[(&[&str], &str, &str, &str)] = &[
        (PJ, "del(.[] as $x ireduce (0; $x))", "[1,2]\n[3,4,5]\n", "[1]\n[3,4]\n"),
        (PJ, "(.[] as $x ireduce (.; .)) = 9", r#"{"a":1}"#, "9\n"),
        (PJ, "del(. as $x ireduce (0; $x))", r#"{"a":1}"#, ""),
        (PJ, "del(.[] as $x ireduce (0; $x))", "[]\n", "[]\n"),
        (PJ, "(.items[] as $x ireduce (.; $x.k)) = 9", r#"{"items":[{"k":1},{"k":2}]}"#, "{\"items\":[{\"k\":1},{\"k\":9}]}\n"),
        (&["-p=json"], "(.[] as $x ireduce (.a; .)) = 9", "{\"a\":1,\"b\":1e2,\"c\":1.0}\n", "a: 9\nb: 100\nc: 1\n"),
        (PJ, "(.[] as $x ireduce (.a; .missing)) = 9", r#"{"a":{"x":1}}"#, "{\"a\":{\"x\":1,\"missing\":9}}\n"),
        (J, "(.a as $x ireduce (.; .m)) = 9", r#"{"a":1}"#, "{\"a\":1,\"m\":9}\n"),
        (J, "(.a[0][] as $x ireduce (.; .m)) = 9", r#"{"a":[[1]]}"#, "{\"a\":[[1]],\"m\":9}\n"),
        (J, "(.[] as $x ireduce (.; .m)) = 9", r#"{"a":1,"m":null}"#, "{\"a\":1,\"m\":{\"m\":9}}\n"),
        (PJ, "(.[] as $x ireduce (.; .missing)) = 9", r#"{"a":1}"#, "{\"a\":1,\"missing\":null}\n"),
        (J, "(.a[] as $x ireduce (.a; .m)) = 9", r#"{"a":{"x":1}}"#, "{\"a\":{\"x\":1,\"m\":null}}\n"),
        (J, "(.. as $x ireduce (.; .m)) = 9", r#"{"a":1}"#, "{\"a\":1,\"m\":{\"m\":null}}\n"),
        (EAJ, "del(.[] as $x ireduce (0; $x))", "[]\n---\n[]\n", "[]\n[]\n"),
        (EAJ, "(. as $x ireduce (0; $x.a)) = .b", "a: 1\nb: 2\n---\na: 10\nb: 20\n", "{\"a\":1,\"b\":2}\n{\"a\":20,\"b\":20}\n"),
        (EAJ, "(. as $x ireduce (0; $x.a | select(di == 1))) = 9", "a: 1\nb: 2\n---\na: 10\nb: 20\n", "{\"a\":1,\"b\":2}\n{\"a\":9,\"b\":20}\n"),
        (EAJ, "(.[] as $x ireduce (.; .m)) = 9", "m: null\n---\nm: null\n", "{\"m\":{\"m\":9}}\n{\"m\":{\"m\":9}}\n"),
        (EAJ, "del(. as $x ireduce ((select(di == 0), select(di == 1)); .))", "a: 1\n---\nb: 2\n---\nc: 3\n", "{\"a\":1}\n{\"c\":3}\n"),
        (EAJ, "(.[] as $x ireduce (.; .m)) = 9", "a: 1\n---\nb: 2\n", "{\"a\":1,\"m\":{\"m\":null}}\n{\"b\":2,\"m\":{\"m\":null}}\n"),
        (EAJ, "(.[] as $x ireduce (.[1]; .m)) = 9", "1:\n  x: 1\n---\n1:\n  y: 2\n", "{\"1\":{\"x\":1,\"m\":{\"m\":9}}}\n{\"1\":{\"y\":2,\"m\":{\"m\":9}}}\n"),
        (EAJ, "(.[] as $x ireduce (0; $x)) |= . + 10", "[1,2]\n---\n[3,4]\n", "[1,2]\n[3,14]\n"),
        (EAJ, "[del(.[] as $x ireduce (.a; .))]", "a: 1\nb: 2\n---\na: 10\nb: 20\n", "[{\"b\":2},{\"b\":20}]\n"),
        (&["ea", "-p=json", "-o=json", "-I0"], "del(.[] as $x ireduce (0; $x))", "[1,2]\n[3,4]\n", "[1,2]\n[3]\n"),
        (&["ea"], "del(.[] as $x ireduce (0; $x))", "- 1 # c1\n- 2 # c2\n---\n- 3 # c3\n- 4 # c4\n", "- 1 # c1\n- 2 # c2\n---\n- 3 # c3\n"),
        (&["ea"], "(.[] as $x ireduce (.a; .)) style = \"double\"", "a: foo\nb: bar\n---\na: baz\nb: qux\n", "a: \"foo\"\nb: bar\n---\na: \"baz\"\nb: qux\n"),
        (&["ea"], "(. as $x ireduce (0; $x.a)) line_comment = \"hi\"", "a: 1\n---\na: 2\n", "a: 1\n---\na: 2 # hi\n"),
        (&["ea"], "del(. as $x ireduce (0; $x))", "a: 1 # c1\n---\nb: 2 # c2\n", "a: 1 # c1\n"),
        (&["ea", "-o=props"], "(.[] as $x ireduce (.a; .)) = 9", "a: 1\n---\na: 2\n", "a = 9\na = 9\n"),
    ];
    for &(flags, f, inp, exp) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(f, inp, flags)?;
        assert_eq!((out.as_str(), err.as_str(), code), (exp, "", 0), "{f}");
    }
    #[rustfmt::skip]
    let declined: &[(&[&str], &str, &str, &str)] = &[
        (J, "(.[] as $x ireduce (.; .[2])) = 9", "[1]\n", "[1,null,9]"),
        (J, "(.items[] as $x ireduce (.; $x.missing)) = 9", r#"{"items":[{"k":1},{"k":2}]}"#, "{\"items\":[{\"k\":1},{\"k\":2,\"missing\":9}]}"),
        (J, "(.[] as $x ireduce ((.a, .); .m)) = 9", r#"{"a":{"x":1}}"#, "{\"a\":{\"x\":1,\"m\":9},\"m\":9}"),
        (J, "((.[] | .a) as $x ireduce (.; .m)) = 9", r#"{"a":{"a":1}}"#, "{\"a\":{\"a\":1},\"m\":null}"),
        (J, "((.[] | .[]) as $x ireduce (.; .m)) = 9", r#"{"a":[1]}"#, "{\"a\":[1],\"m\":null}"),
        (J, "(.a[-1][] as $x ireduce (.a[-1]; .m)) = 9", r#"{"a":[{"x":1}]}"#, "{\"a\":[{\"x\":1,\"m\":9}]}"),
        (EAJ, "(.[] as $x ireduce (.a; . + 1)) = 9", "a: 1\n---\na: 2\n", "{\"a\":9}\n{\"a\":9}"),
        (EAJ, "(.[] as $x ireduce (.a; .)) = 9", "1\n---\n2\n", "{\"a\":9}\n{\"a\":9}"),
    ];
    for &(flags, f, inp, bad) in declined {
        assert_ne!(run_yq_stdin_with_stderr(f, inp, flags)?.0.trim(), bad);
    }
    let (f1, f2) = (NamedTempFile::new()?, NamedTempFile::new()?);
    let (fp1, fp2, p1) = (f1.path(), f2.path(), f1.path().to_str().unwrap());
    let (pji, eai) = (&["-p=json", "-o=json", "-I0", "-i"], &["ea", "-i"]);
    let q1 = "(. as $x ireduce (0; $x.a)) = 9";
    let q2 = "(.[] as $x ireduce (.a; .)) = 9";
    write(fp1, "[1,2]\n")?;
    assert_eq!(run_yq_file("del(.[] as $x ireduce (0; $x))", p1, pji)?.1, 0);
    assert_eq!(read_to_string(fp1)?, "[1]\n");
    write(fp1, "a: 1 # f1\nb: 2\n")?;
    write(fp2, "a: 10 # f2\nb: 20\n")?;
    let (out, err, code) = run_yq_files(q1, &[fp1, fp2], &["ea"])?;
    assert_eq!((err.as_str(), code), ("", 0));
    assert_eq!(out, "a: 1 # f1\nb: 2\n---\na: 9 # f2\nb: 20\n");
    assert_eq!(run_yq_file(q2, p1, eai)?.1, 0);
    assert_eq!(read_to_string(fp1)?, "a: 9 # f1\nb: 2\n");
    write(fp1, "a: 1\nb: 2\n")?;
    write(fp2, "a: 10\nb: 20\n")?;
    assert_eq!(run_yq_files(q1, &[fp1, fp2], eai)?.2, 0);
    assert_eq!(read_to_string(fp1)?, "a: 1\nb: 2\n---\na: 9\nb: 20\n");
    Ok(())
}
