//! #9854: an anchor that no alias names kept a write after an earlier write from selecting by `line`,
//! so each position in its target was `0` and `select(line == 0)` took every node.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

/// `a`'s members are on lines 3 and 4, `d` on 5, and `s`'s items on 7 and 8.
const DOC: &str = "x: &k 1\na:\n  b: 1\n  c: 2\nd: 5\ns:\n  - 1\n  - 2\n";

/// Captured from yq v4.53.3.
#[test]
#[rustfmt::skip]
fn a_write_selects_by_line_beside_an_anchor_9854() -> Result<()> {
    for (filter, want) in [
        (".zz += 5 | del(.[] | select(line == 0))", r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2]}"#),
        (r#".a |= . + {"q": 1} | del(.a[] | select(line == 0))"#, r#"{"x":1,"a":{"b":1,"c":2},"d":5,"s":[1,2]}"#),
        (r#".a += {"q": 1} | (.a[] | select(line == 0)) = 9"#, r#"{"x":1,"a":{"b":1,"c":2,"q":9},"d":5,"s":[1,2]}"#),
        (".d = 6 | del(.a[] | select(line < 4))", r#"{"x":1,"a":{"c":2},"d":6,"s":[1,2]}"#),
        (".d = 6 | (.a[] | select(line != 3)) |= 9", r#"{"x":1,"a":{"b":1,"c":9},"d":6,"s":[1,2]}"#),
        (".d = 6 | del(.. | select(line == 4))", r#"{"x":1,"a":{"b":1},"d":6,"s":[1,2]}"#),
        // The items of `s` have lost their lines, and the members of `a` have not.
        (".s |= reverse | del(.a[] | select(line < 4))", r#"{"x":1,"a":{"c":2},"d":5,"s":[2,1]}"#),
    ] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((code, out.trim_end()), (0, want), "{filter}: {err}");
    }
    Ok(())
}
