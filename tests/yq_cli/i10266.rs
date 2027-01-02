//! #10266: yq reads an arithmetic or comparison operator after `del(X)` as part of what it
//! deletes, so `del(.c) == 1` is `del((.c) == 1)`; here it replaced the document with `false`, and
//! `-i` wrote that. Every expected output is a live yq v4.53.3 capture.

use anyhow::Result;
use tempfile::TempDir;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const DOC: &str = "m: {k: 1, j: 2}\ns: [1, 2, 3]\nc: 1\n";

/// Filters and their compact JSON answers, joined by `;`.
type Rows = &'static [(&'static str, &'static str)];

#[rustfmt::skip]
const JOINED: Rows = &[
    ("del(.c) == 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) != 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c)==1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) == -1.5", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) == null", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    (r#"del(.c) != "a" == true"#, r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.m) == 1", r#"{"s":[1,2,3],"c":1}"#),
    ("del(.m).k == 1", r#"{"m":{"j":2},"s":[1,2,3],"c":1}"#),
    ("del(.s)[0] == 1", r#"{"m":{"k":1,"j":2},"s":[2,3],"c":1}"#),
    (r#"del(.m["k"]) == 1"#, r#"{"m":{"j":2},"s":[1,2,3],"c":1}"#),
    ("del(.s[]) == 2", r#"{"m":{"k":1,"j":2},"s":[],"c":1}"#),
    ("del(.s[-1]) != 1", r#"{"m":{"k":1,"j":2},"s":[1,2],"c":1}"#),
    ("del(.m.k?) == 1", r#"{"m":{"j":2},"s":[1,2,3],"c":1}"#),
    ("del(.z) == 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3],"c":1}"#),
    ("del(.c) == 1 | .m", r#"{"k":1,"j":2}"#),
    ("del(.c) == 1, .m", r#"{"m":{"k":1,"j":2},"s":[1,2,3]};{"k":1,"j":2}"#),
    ("del(.c) == 1 and true", "true"),
    (".m |= del(.k) == 1", r#"{"m":{"j":2},"s":[1,2,3],"c":1}"#),
    ("with(.m; del(.k) == 1 | .z = 3)", r#"{"m":{"j":2,"z":3},"s":[1,2,3],"c":1}"#),
    (".m | del(.k) == 1", r#"{"j":2}"#),
    ("[del(.c) == 1]", r#"[{"m":{"k":1,"j":2},"s":[1,2,3]}]"#),
    (r#"{"x": del(.c) == 1, "y": 2}"#, r#"{"x":{"m":{"k":1,"j":2},"s":[1,2,3]},"y":2}"#),
    ("1 == del(.c) == 1", "false"),
    ("(.m | del(.k) == 1) as $x | .", r#"{"m":{"j":2},"s":[1,2,3],"c":1}"#),
    (".q = (.m | del(.k) == 1)", r#"{"m":{"j":2},"s":[1,2,3],"c":1,"q":{"j":2}}"#),
    (".s[0] as $v | del(.s) == 1", r#"{"m":{"k":1,"j":2},"c":1}"#),
    ("del(.c) < 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) <= 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) > 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) >= 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) + 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) - 1", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) * 2", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) / 2", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) % 2", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    (r#"del(.m) + {"z": 1}"#, r#"{"s":[1,2,3],"c":1}"#),
    (r#"del(.m) * {"z": 1}"#, r#"{"s":[1,2,3],"c":1}"#),
    (r#"del(.m) *d {"k": [5]}"#, r#"{"s":[1,2,3],"c":1}"#),
    (r#"del(.s) + [1, "a"]"#, r#"{"m":{"k":1,"j":2},"c":1}"#),
    ("del(.s) - [1]", r#"{"m":{"k":1,"j":2},"c":1}"#),
    (r#"del(.m) == {"k": 1}"#, r#"{"s":[1,2,3],"c":1}"#),
    ("del(.c) + 1 == 2", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) == 1 + 2", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) * 2 + 3", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.c) - 1 - 2", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.m).k + 1", r#"{"m":{"j":2},"s":[1,2,3],"c":1}"#),
    ("del(.s)[0] - 1, .c", r#"{"m":{"k":1,"j":2},"s":[2,3],"c":1};1"#),
    ("del(.c) + 1 | del(.m) == 2", r#"{"s":[1,2,3]}"#),
    (".m | del(.k) + 1", r#"{"j":2}"#),
];

/// An operator that is not joined: `//`, an operand that is no literal, a `del` that may name its
/// own input, and arithmetic in a nested expression.
#[rustfmt::skip]
const KEPT: Rows = &[
    ("(del(.c)) == 1", "false"),
    (".s |= map(del(.z) // .)", r#"{"m":{"k":1,"j":2},"s":[1,2,3],"c":1}"#),
    (".s |= map_values(del(.) == 1)", r#"{"m":{"k":1,"j":2},"s":[],"c":1}"#),
    (".s[] |= del(.) + 1", r#"{"m":{"k":1,"j":2},"s":[],"c":1}"#),
    ("with(.s[]; del(.) == 1)", r#"{"m":{"k":1,"j":2},"s":[],"c":1}"#),
    (r#".q = (.m | del(.k) // "x")"#, r#"{"m":{"j":2},"s":[1,2,3],"c":1,"q":{"j":2}}"#),
    (".q = (.m | del(.k) * null)", r#"{"m":{"j":2},"s":[1,2,3],"c":1,"q":{"j":2}}"#),
    ("(.s | del(.[0]) + 1) as $x | .", r#"{"m":{"k":1,"j":2},"s":[2,3],"c":1}"#),
    ("del(.c) // (.m | tag)", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    (r#"del(.c) // {"a": 1} | .m"#, r#"{"k":1,"j":2}"#),
    ("del(.c) // 2", r#"{"m":{"k":1,"j":2},"s":[1,2,3]}"#),
    ("del(.m // .s) // 1", r#"{"s":[1,2,3],"c":1}"#),
];

#[test]
fn an_operator_after_del_is_part_of_what_it_deletes_10266() -> Result<()> {
    for (filter, expected) in JOINED.iter().chain(KEPT) {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I0"])?;
        let stdout = stdout.trim_end().replace('\n', ";");
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*expected, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

#[test]
fn in_place_keeps_the_rest_of_the_file_10266() -> Result<()> {
    let dir = TempDir::new()?;
    let file = dir.path().join("d.yaml");
    std::fs::write(&file, "# h\na: &x {k: 1} # a\nb: *x\nc: 1\n")?;
    let status = std::process::Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .args(["yq", "-i", "del(.c) == 1"])
        .arg(&file)
        .status()?;
    assert!(status.success());
    assert_eq!(
        std::fs::read_to_string(&file)?,
        "# h\na: &x {k: 1} # a\nb: *x\n"
    );
    Ok(())
}

/// yq refuses each of these too: a missing operand, a negative number beside the `del`, a type
/// error between the deleted value and the other operand, and a number out of range.
#[test]
fn what_yq_refuses_is_refused_10266() -> Result<()> {
    for filter in [
        "del(.c) ==",
        "del(.c) +",
        "del(.c) -1",
        "del(.c) + {\"z\": 1}",
        "del(.m) + \"x\"",
        "del(.s) < 1",
        "del(.c) == 1e400",
        "del(.c) == 99999999999999999999",
        "del(.c) != -9223372036854775809",
        "del(.c) + 1e400",
    ] {
        let (stdout, _, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn jq_mode_still_compares_the_result_10266() -> Result<()> {
    for (filter, expected) in [
        ("del(.a) == {\"b\":2}", "true\n"),
        ("del(.a) + {\"c\":3}", "{\"b\":2,\"c\":3}\n"),
    ] {
        let (stdout, code) = run_jq_stdin(filter, "{\"a\":1,\"b\":2}", &["-c"])?;
        assert_eq!((stdout.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
