//! #6933: object `*` with the `+` or `?` merge flag keeps the presentation of the entries it merges
//! (comments, quoting, custom tags, flow style), as the unflagged `*` does.
//!
//! Every expected output was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: 1 # ca\nb: 2 # cb\nsq: 'hi' # csq\nt1: !foo 1 # ct1\nn: ~ # cn\nm:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    p: 9 # cp\nm2:\n  # hk2\n  k: 7 # ck2\n  # hz\n  z: 8 # cz\n  sub:\n    q: 10 # cq\nfm: {k: 1, j: 'r'}\npl:\n  - 3\nl:\n  - 1 # c0\n";

fn check(rows: &[(&str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, DOC, &[])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn mul_append_flag_keeps_entry_presentation_6933() -> Result<()> {
    check(&[
        ("{\"x\": .a} as $v | $v *+ {\"x\": 5}", "x: 5 # ca\n"),
        ("{\"x\": .a} as $v | $v *+ {\"x\": .b}", "x: 2 # cb\n"),
        ("{\"x\": .sq} as $v | $v *+ {\"x\": \"world\"}", "x: 'world' # csq\n"),
        ("{\"x\": .t1} as $v | $v *+ {\"x\": 5}", "x: !foo 5 # ct1\n"),
        ("{\"x\": .n} as $v | $v *+ {\"x\": 5}", "x: 5 # cn\n"),
        ("{\"x\": .sq} as $v | $v *+ {\"x\": 5} *+ {\"x\": .b}", "x: 2 # cb\n"),
        ("{\"x\": .a} *+ {\"x\": 5} | @props", "# ca\nx = 5\n\n"),
        ("{\"x\": .m} *+ {\"x\": .sq} | to_props", "# csq\nx = hi\n\n"),
        (".m as $v | $v *+ .m2", "# hk2\nk: 7 # ck2\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  p: 9 # cp\n  q: 10 # cq\n# hz\nz: 8 # cz\n"),
        (".m *+ .m2 | @props", "# hk2 ck2\nk = 7\n\n# hj cj\nj = w\n\n# cp\nsub.p = 9\n\n# cq\nsub.q = 10\n\n# hz cz\nz = 8\n\n"),
        ("{\"x\": .m} as $v | $v *+ {\"x\": .m2}", "x:\n  # hk2\n  k: 7 # ck2\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    p: 9 # cp\n    q: 10 # cq\n  # hz\n  z: 8 # cz\n"),
        ("{\"x\": .m} *+ {\"x\": .m2} | to_props", "# hk2 ck2\nx.k = 7\n\n# hj cj\nx.j = w\n\n# cp\nx.sub.p = 9\n\n# cq\nx.sub.q = 10\n\n# hz cz\nx.z = 8\n\n"),
        ("{\"x\": .fm} as $v | $v *+ {\"x\": {\"k\": .a}}", "x: {k: 1, # ca\n  j: 'r'}\n"),
        (".fm as $v | $v *+ {\"k\": 2}", "{k: 2, j: 'r'}\n"),
        ("{\"x\": .a} as $v | $v *+ {\"y\": .sq}", "x: 1 # ca\ny: 'hi' # csq\n"),
        ("{\"x\": .a} as $v | $v *+ {\"y\": .sq} | to_entries", "- key: x\n  value: 1 # ca\n- key: y\n  value: 'hi' # csq\n"),
        ("{\"x\": .a} as $v | $v *+ {\"y\": .sq} | to_yaml", "x: 1 # ca\ny: 'hi' # csq\n\n"),
        ("{\"x\": .a} as $v | $v *+ {\"y\": .m}", "x: 1 # ca\ny:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    p: 9 # cp\n"),
        ("{} *+ {\"x\": .l} | to_props", "# c0\nx.0 = 1\n\n"),
        ("{\"x\": .pl, \"y\": .a} as $v | $v *+ {\"x\": .pl}", "x:\n  - 3\n  - 3\ny: 1 # ca\n"),
        ("{\"x\": .pl, \"y\": .a} *+ {\"x\": .pl} | @props", "x.0 = 3\nx.1 = 3\n\n# ca\ny = 1\n\n"),
    ])
}

/// `?` adds no entry, and an entry it does not add leaves no comment behind.
#[test]
#[rustfmt::skip]
fn mul_only_existing_flag_keeps_entry_presentation_6933() -> Result<()> {
    check(&[
        ("{\"x\": .a} as $v | $v *? {\"x\": 5}", "x: 5 # ca\n"),
        ("{\"x\": .a} as $v | $v *? {\"x\": .b}", "x: 2 # cb\n"),
        ("{\"x\": .sq} as $v | $v *? {\"x\": \"world\"}", "x: 'world' # csq\n"),
        ("{\"x\": .t1} as $v | $v *? {\"x\": 5}", "x: !foo 5 # ct1\n"),
        ("{\"x\": .n} as $v | $v *? {\"x\": 5}", "x: 5 # cn\n"),
        ("{\"x\": .sq} as $v | $v *? {\"x\": 5} *? {\"x\": .b}", "x: 2 # cb\n"),
        ("{\"x\": .a} *? {\"x\": 5} | @props", "# ca\nx = 5\n\n"),
        ("{\"x\": .m} *? {\"x\": .sq} | to_props", "# csq\nx = hi\n\n"),
        (".m as $v | $v *? .m2", "# hk2\nk: 7 # ck2\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  p: 9 # cp\n"),
        (".m *? .m2 | @props", "# hk2 ck2\nk = 7\n\n# hj cj\nj = w\n\n# cp\nsub.p = 9\n\n"),
        ("{\"x\": .m} as $v | $v *? {\"x\": .m2}", "x:\n  # hk2\n  k: 7 # ck2\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    p: 9 # cp\n"),
        ("{\"x\": .m} *? {\"x\": .m2} | to_props", "# hk2 ck2\nx.k = 7\n\n# hj cj\nx.j = w\n\n# cp\nx.sub.p = 9\n\n"),
        ("{\"x\": .fm} as $v | $v *? {\"x\": {\"k\": .a}}", "x: {k: 1, # ca\n  j: 'r'}\n"),
        (".fm as $v | $v *? {\"k\": 2}", "{k: 2, j: 'r'}\n"),
        ("{\"x\": .a} *? {\"x\": .pl} | @props", "x.0 = 3\n\n"),
        ("{\"x\": .a} as $v | $v *? {\"x\": .b, \"y\": .sq}", "x: 2 # cb\n"),
        ("{\"x\": .a} *? {\"y\": .sq, \"x\": .b} | @props", "# cb\nx = 2\n\n"),
        ("{\"x\": .a, \"y\": .sq} *? {\"x\": .m} | @props", "# csq\ny = hi\n\n"),
        ("{\"x\": .a} *? {\"x\": .l} | @props", "# c0\nx.0 = 1\n\n"),
        ("{} *? {\"x\": .a} | @props", "\n"),
        ("{\"x\": .a} as $v | $v *?+ {\"x\": .b, \"y\": .sq}", "x: 2 # cb\n"),
    ])
}

/// yq refuses to encode an integer past `int64` as JSON wherever a merge brings its node in.
#[test]
fn flagged_mul_still_finds_an_integer_json_cannot_hold_6933() -> Result<()> {
    let doc = "a: 1 # ca\nbad: 9223372036854775808\n";
    for op in ["*+", "*?"] {
        let filter = format!("{{\"x\": .a}} {op} {{\"x\": .bad}} | to_json");
        let (_, err, code) = run_yq_stdin_with_stderr(&filter, doc, &[])?;
        assert_eq!((code, err.contains("ParseInt")), (1, true), "{filter}");
    }
    let filter = "{\"x\": .a} *? {\"x\": 5, \"y\": .bad} | to_json";
    let (out, _, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
    assert_eq!((out.as_str(), code), ("{\n  \"x\": 5\n}\n\n", 0));
    Ok(())
}
