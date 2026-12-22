//! #4184: a `{...}` holding a bare `COLLECT_OBJECT` entry collects across the whole context list
//! instead of per input node, and two trailing bare entries with the same yq list identity
//! collapse (`{$z, $z}`, `{., .}`), matching yq v4.53.3.
//!
//! Every output and error was captured live from `/Users/jky/.local/bin/yq` v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

#[test]
fn test_bare_object_collects_across_context_4184() -> Result<()> {
    let args = &["-p=json", "-o=json", "-I=0"];
    for (doc, filter, expected) in [
        (r#"{"l":[1,2]}"#, "[.l[] | {.nope}]", "[{}]\n"),
        (r#"{"l":[1,2]}"#, ".l[] | {.nope}", "{}\n"),
        (
            r#"{"l":[1,2]}"#,
            "[.l[] | .missing | {.nope} | path]",
            "[[]]\n",
        ),
        (r#"{"l":[]}"#, "[.l[] | {.nope}]", "[{}]\n"),
        (r#"{"a":1}"#, "select(false) | {.k}", "{}\n"),
        (
            r#"{"a":1}"#,
            r#"select(false) | {.k, "x": 1}"#,
            "{\"x\":1}\n",
        ),
        (r#"{"a":1}"#, "select(false) | {1}", ""),
        (
            r#"{"a":1}"#,
            r#"select(false) | {"a": .x, "b": 1, .k}"#,
            "{\"b\":1}\n",
        ),
        (
            r#"{"a":1}"#,
            "select(false) | {(1, 2): 3, .k}",
            "{\"1\":3}\n{\"2\":3}\n",
        ),
        (
            r#"{"a":1}"#,
            r#"select(false) | {"x": (.k | select(false)), "y": 1, .k}"#,
            "{\"y\":1}\n",
        ),
        (
            "null",
            r#"[1, 2] as $y | select(false) | {"a": $y[0], .k}"#,
            "{\"a\":1}\n{\"a\":2}\n",
        ),
        (
            "null",
            r#"[[1,2]] as $y | select(false) | {"a": $y[-5], .k}"#,
            "{\"a\":[1,2]}\n",
        ),
        (r#"{"a":1}"#, "[1, 2] | [.[] | {.nope}]", "[{}]\n"),
        (r#"[{"k":[1]},{"k":[2,3]}]"#, ".[] | {.k}", ""),
        (r#"[{"k":[{"a":1}]},{"k":[{"b":2}]}]"#, ".[] | {.k}", "2\n"),
        (
            r#"[{"k":[{"a":1},{"b":2}]},{"k":[{"c":3},{"d":4}]}]"#,
            ".[] | {.k}",
            "3\n8\n",
        ),
        (
            r#"[{"k":[{"a":{"x":1}}]},{"k":[{"a":{"y":2}}]}]"#,
            ".[] | {.k}",
            "{\"x\":1,\"y\":2}\n",
        ),
        (
            r#"[{"a":[{"x":1}],"b":[{"y":2}]},{"a":[{"z":3}],"b":[{"w":4}]}]"#,
            ".[] | {.a, .b}",
            "24\n",
        ),
        (r#"[{},{"k":[{"a":1}]}]"#, ".[] | {.k}", ""),
        (
            r#"[{"k":[{"a":1},{"b":2}],"n":0},{"k":[{"c":3},{"d":4}],"n":0}]"#,
            r#".[] | {"x": (.n | select(. > 0)), .k}"#,
            "3\n8\n",
        ),
        (
            r#"{"l":[1,2]}"#,
            r#"[.l[] | {.nope, "a": 1}]"#,
            "[{\"a\":1},{\"a\":1}]\n",
        ),
        (
            r#"[{"a":[{"x":2}],"b":[{"y":3}]},{"a":[{"z":5}],"b":[{"w":7}]}]"#,
            r#".[] | {.a, "p": (.n | select(false)), .b}"#,
            "21\n",
        ),
        (
            r#"[{"k":[{"a":1}],"n":5},{"k":[{"b":2}],"n":0},{"k":[{"c":3}],"n":6}]"#,
            ".[] | select(.n > 0) | {.k}",
            "3\n",
        ),
        (
            r#"[{"k":[{"a":1}]},{"k":[{"b":2}]}]"#,
            ".[] | {.k} | . + 10",
            "12\n",
        ),
        (
            r#"[{"k":[{"a":1}]},{"k":[{"b":2}]}]"#,
            ".[] | {.k} | (., . + 10)",
            "2\n12\n",
        ),
        (
            r#"[{"k":[{"a":1}]},{"k":[{"b":2}]}]"#,
            r#".[] | {"z": {.k}}"#,
            "{\"z\":1}\n{\"z\":2}\n",
        ),
        (
            r#"[{"k":[{"a":1}]},{"k":[{"b":2}]}]"#,
            ".[] | {.k} | key",
            "",
        ),
        (
            r#"[{"k":[{"a":1}]},{"k":[{"b":2}]}]"#,
            ".[] | {.k} | path",
            "[]\n",
        ),
        (r#"[{"k":[{"a":2}]},{"k":[{"b":3}]}]"#, "map({.k})", "[6]\n"),
        ("[1, 2]", "map({.nope})", "[{}]\n"),
        (r#"[{"a":1},{"a":2}]"#, "map({.nope})", "[]\n"),
        ("[]", "map({.nope})", "[]\n"),
        (
            r#"{"v":[{"p":1,"q":5},{"p":2,"q":0},{"p":3,"q":7}]}"#,
            r#".v[] | {"n": .p, "m": (.q | select(. > 1))}"#,
            "{\"n\":1,\"m\":5}\n{\"n\":3,\"m\":7}\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} over {doc}");
    }
    Ok(())
}

#[test]
fn test_bare_object_context_errors_4184() -> Result<()> {
    let args = &["-p=json", "-o=json", "-I=0"];
    for (doc, filter, needle) in [
        (r#"[{"k":[1,2],"n":5},{"k":[3],"n":6},{"k":[4,5,6],"n":7}]"#, ".[] | {.k}", "CollectObject: mismatching node sizes; are you creating a map with mismatching key value pairs?"),
        (r#"[{"x":{"k":[1,2]}},{"x":{"k":[3]}}]"#, ".[] | .x | {.k} | path", "CollectObject: mismatching node sizes"),
        (r#"[{"k":[2,3]},{"k":1}]"#, ".[] | {.k}", "CollectObject: mismatching node sizes"),
        (r#"[{"k":[{"a":1}],"n":5},{"k":[{"b":2}],"n":6}]"#, r#".[] | {"x": .n, .k}"#, "CollectObject: mismatching node sizes"),
        (r#"[{"k":[{"a":1}],"n":5},{"k":[{"b":2}],"n":6}]"#, r#".[] | {.k, "x": .n}"#, "cannot multiply !!int with !!map"),
        (r#"[{"k":[1,2]},{"k":[3]}]"#, "map({.k})", "CollectObject: mismatching node sizes"),
        (r#"[{"k":[1,2]},{"k":[3]}]"#, r#".[] | {.k, error("boom")}"#, "boom"),
        (r#"[{"k":[{"a":1}],"n":0},{"k":[{"b":2}],"n":1}]"#, r#".[] | {.k, "x": (select(.n == 1) | error("pair boom"))}"#, "pair boom"),
        (r#"{"a":1}"#, "select(false) | {([1]): 1, .k}", "as object key"),
        (r#"{"a":1}"#, r#"select(false) | {"x": 1, 1}"#, "CollectObject: mismatching node sizes"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(stdout, "", "{filter} over {doc}");
        assert_ne!(code, 0, "{filter} over {doc}");
        assert!(stderr.contains(needle), "{filter}: {stderr}");
    }
    Ok(())
}

#[test]
fn test_bare_object_eval_all_and_repeat_var_4184() -> Result<()> {
    let ea_args = &["ea", "-o=json", "-I=0"];
    let (out, code) = run_yq_stdin("{.k}", "k: [{x: 1}]\n---\nk: [{y: 2}]\n", ea_args)?;
    assert_eq!((out.as_str(), code), ("2\n", 0));
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr("{.k}", "k: [1, 2]\n---\nk: [3]\n", ea_args)?;
    assert_eq!(stdout, "");
    assert_ne!(code, 0);
    assert!(
        stderr.contains("CollectObject: mismatching node sizes"),
        "{stderr}"
    );

    let args = &["-p=json", "-o=json", "-I=0"];
    for (doc, filter, expected) in [
        ("null", "[[1,2],[3,4]] as $z | {$z, $z}", "1\n2\n3\n4\n"),
        (
            "null",
            "[[1,2],[3,4]] as $z | {$z, ($z | .)}",
            "1\n2\n3\n4\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | {($z | .), $z}",
            "1\n2\n3\n4\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | {$z, $z, $z}",
            "1\n2\n2\n4\n9\n12\n12\n16\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | $z as $w | {$z, $w}",
            "1\n2\n2\n4\n9\n12\n12\n16\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | {(. | $z), $z}",
            "1\n2\n2\n4\n9\n12\n12\n16\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | {$z, (. | $z)}",
            "1\n2\n2\n4\n9\n12\n12\n16\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | [[5,6],[7,8]] as $y | {$y, $z, $z}",
            "5\n10\n6\n12\n21\n28\n24\n32\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | [[5,6],[7,8]] as $y | {$z, $z, $y}",
            "5\n6\n10\n12\n10\n12\n20\n24\n63\n72\n84\n96\n84\n96\n112\n128\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | select(false) | {$z}",
            "1\n2\n3\n4\n",
        ),
        (
            "null",
            "[[1,2],[3,4]] as $z | select(false) | {$z, $z}",
            "1\n2\n3\n4\n",
        ),
        (
            "null",
            r#"[[{"p":2}],[{"q":3}]] as $z | {"a": 1, $z, $z}"#,
            "{\"a\":1,\"p\":2}\n",
        ),
        ("[[1,2],[3,4]]", "{., .}", "1\n2\n3\n4\n"),
        ("[[1,2],[3,4]]", "{., ., .}", "1\n2\n2\n4\n9\n12\n12\n16\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} over {doc}");
    }
    Ok(())
}
