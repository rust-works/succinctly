//! #9854: `line` was `0` for each entry of a `with_entries` after an earlier write or in a `|=`, so
//! `select(.value | line != 0)` dropped them all, and for each item of a target with several keys in
//! one bracket, so `select(line == 0)` took them all. Both lost data with exit code 0.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// `a`'s members are on lines 2, 3 and 4, with the mapping in `z` on 5, and `s`'s items on 8 to 10.
const DOC: &str = "a:\n  x: 1\n  y: 2\n  z:\n    k: 4\nb: 2\ns:\n  - 1\n  - 2\n  - 3\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((code, out.trim_end()), (0, *want), "{filter}: {err}");
    }
    Ok(())
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_with_entries_after_a_write_reads_each_line_9854() -> Result<()> {
    check(&[
        (r#".a += {"q": 1} | .a |= with_entries(select(.value | line != 0)) | .a"#, r#"{"x":1,"y":2,"z":{"k":4}}"#),
        (".a.q = 1 | .a |= with_entries(select((.value | line) == 3)) | .a", r#"{"y":2}"#),
        (".a.q = 1 | .a |= with_entries(select(.value | line == 0)) | .a", r#"{"q":1}"#),
        (".a.q = 1 | .a |= with_entries(select(.key | line != 0)) | .a", r#"{"x":1,"y":2,"z":{"k":4}}"#),
        (".a.q = 1 | .a | with_entries(select(.value | line != 0))", r#"{"x":1,"y":2,"z":{"k":4}}"#),
        (".b = 1 | with_entries(select(.value | line > 5))", r#"{"b":1,"s":[1,2,3]}"#),
        ("del(.a.x) | .a |= with_entries(select(.value | line == 3)) | .a", r#"{"y":2}"#),
        (".a.q = 1 | .a |= with_entries(select(.value.k | line == 5)) | .a", r#"{"z":{"k":4}}"#),
        (r#".a.q = 1 | .a |= with_entries(select((.value | line) == 3 or .key == "q")) | .a"#, r#"{"y":2,"q":1}"#),
        (".a.q = 1 | .a |= with_entries(select(line == 0)) | .a", r#"{"x":1,"y":2,"z":{"k":4},"q":1}"#),
        (".a.q = 1 | .a |= with_entries(.value = (.value | line)) | .a", r#"{"x":2,"y":3,"z":5,"q":0}"#),
        (".a.q = 1 | .a |= with_entries(.value = [(.key | line), (.value | column)]) | .a", r#"{"x":[2,6],"y":[3,6],"z":[4,5],"q":[0,0]}"#),
        (".a.q = 1 | .a | with_entries(.value = (.value | line))", r#"{"x":2,"y":3,"z":5,"q":0}"#),
        (".a.q = 1 | .a | with_entries((.value | select(line == 3)) = 9)", r#"{"x":1,"y":9,"z":{"k":4},"q":1}"#),
        (".a.q = 1 | .a | with_entries(.value = 9 | select(.value | line == 3))", r#"{"y":9}"#),
        (".a.q = 1 | .a |= with_entries(.value = 9 | select(.value | line > 2)) | .a", r#"{"y":9,"z":9}"#),
        (".s += [9] | .s |= with_entries(select(.value | line != 0)) | .s", r#"{"0":1,"1":2,"2":3}"#),
        (".s += [9] | .s |= with_entries(select(.key | line != 0)) | .s", "{}"),
        ("del(.s[0]) | .s |= with_entries(.value = (.value | line)) | .s", r#"{"0":9,"1":10}"#),
        (r#".a = {"q": 1} | .a |= with_entries(select(.value | line != 0)) | .a"#, "{}"),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_with_entries_in_an_update_reads_each_line_9854() -> Result<()> {
    check(&[
        (".a |= with_entries(select(.value | line != 0)) | .a", r#"{"x":1,"y":2,"z":{"k":4}}"#),
        (".a |= with_entries(select(.value | line == 3)) | .a", r#"{"y":2}"#),
        (".a |= with_entries(select((.key | line) > 2)) | .a", r#"{"y":2,"z":{"k":4}}"#),
        (".a |= with_entries(.value = (.value | line)) | .a", r#"{"x":2,"y":3,"z":5}"#),
        (".a.z |= with_entries(select(.value | line == 5)) | .a", r#"{"x":1,"y":2,"z":{"k":4}}"#),
        (".s |= with_entries(select(.value | line == 9)) | .s", r#"{"1":2}"#),
        (".a |= with_entries(select(.value | line == 0)) | .a", "{}"),
        (".a |= (with_entries(select(.value | line < 4)) | length) | .a", "2"),
    ])
}

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn several_keys_in_a_bracket_select_by_line_9854() -> Result<()> {
    check(&[
        (".zz = 5 | (.s[0, 1] | select(line == 0)) = 9 | .s", "[1,2,3]"),
        (".zz = 5 | (.s[0, 1] | select(line != 0)) = 9 | .s", "[9,9,3]"),
        (".zz = 5 | (.s[0, 2] | select(line == 10)) = 9 | .s", "[1,2,9]"),
        (".zz = 5 | del(.s[0, 2] | select(line == 0)) | .s", "[1,2,3]"),
        (".zz = 5 | del(.s[2, 0] | select(line > 7)) | .s", "[2]"),
        (".zz = 5 | (.s[0, 1] | select(line == 0)) |= 9 | .s", "[1,2,3]"),
        (".zz = 5 | (.s[1, 0] | select(line == 9)) += 5 | .s", "[1,7,3]"),
        (".zz = 5 | with(.s[0, 1] | select(line == 0); . = 9) | .s", "[1,2,3]"),
        (".s += [4] | (.s[2, 3] | select(line == 0)) = 9 | .s", "[1,2,3,9]"),
        (".s += [4] | del(.s[2, 3] | select(line == 0)) | .s", "[1,2,3]"),
        (r#".zz = 5 | (.a["x", "y"] | select(line == 0)) = 9 | .a"#, r#"{"x":1,"y":2,"z":{"k":4}}"#),
        (r#".zz = 5 | (.a["x", "y"] | select(line == 3)) = 9 | .a"#, r#"{"x":1,"y":9,"z":{"k":4}}"#),
        (".zz = 5 | ((.s[0], .s[1]) | select(line == 0)) = 9 | .s", "[1,2,3]"),
        (".zz = 5 | del((.s[0], .a.x) | select(line == 8)) | [.s, .a.x]", "[[2,3],1]"),
        (".zz = 5 | (.b, (.s[1] | select(line == 0))) = 9 | [.b, .s]", "[9,[1,2,3]]"),
    ])
}

/// A write in the body copies the positions of its own entry, not of every entry: with those, this
/// takes time quadratic in the entries.
#[test]
fn a_write_in_a_with_entries_over_many_entries_9854() -> Result<()> {
    let mut doc = String::from("a:\n");
    for i in 0..5000 {
        doc.push_str(&format!("  k{i}: 0\n"));
    }
    let filter = ".a |= with_entries(.value = (.value | line)) | .a.k4999";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, &doc, &["-o=json", "-I=0"])?;
    assert_eq!((code, out.trim_end()), (0, "5001"), "{err}");
    Ok(())
}

/// The items that `reverse` moved have lines in yq, which are not known here.
#[test]
fn a_with_entries_over_moved_items_is_refused_9854() -> Result<()> {
    let filter = ".s |= reverse | .s |= with_entries(select(.value | line == 0))";
    let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
    assert_eq!((code, out.as_str()), (1, ""), "{err}");
    assert!(err.contains("(#9645)"), "{err}");
    Ok(())
}
