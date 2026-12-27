//! #6933: scalar-over-scalar `*` presentation (comments, quoting, custom/core tags, chains) and
//! nested `*` merges taking entries from document mappings wrapped inside constructions.
//!
//! Every expected output was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC1: &str = "a: 1 # ca\nb: 2 # cb\nbare: 3\nsq: 'hi' # csq\ndq: \"lo\" # cdq\nps: plain # cps\nsq2: 'new'\ndq2: \"new\" # cdq2\nps2: bare\nt1: !foo 1 # ct1\nt2: !bar 2 # ct2\nts: !foo 'hi' # cts\nts2: !bar \"lo\"\ncs: !!str 1 # ccs\nci: !!int 1 # cci\nns: ! 1 # cns\nn: ~ # cn\nlit: |\n  hello\n  world\nanc_a: &aa 1 # caa\nanc_b: &ab 2 # cab\nal_a: *aa\nnul_s: !!null foo # cnuls\nm1:\n  # hk1\n  k: 1 # ck1\n  s: 'hi' # cs1\n  t: !foo 1 # ct1\nm2:\n  # hk2\n  k: 5\n  s: bare\n  t: 9\n";

const DOC2: &str = "a: 1 # ca\nm:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\nm2:\n  # hk2\n  k: 7 # ck2\n  # hz\n  z: 8 # cz\n  sub:\n    q: 10 # cq\nfm: {k: 1, j: 'r'}\nam: &am\n  k: 1 # cam\nal_m: *am\nnm: !!null {k: 1}\n";

fn check(doc: &str, rows: &[(&[&str], &str, &str)]) -> Result<()> {
    let mut wrong = Vec::new();
    for (flags, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn scalar_over_scalar_mul_presentation_6933() -> Result<()> {
    check(DOC1, &[
        (&[], "{\"x\": .a} as $v | $v * {\"x\": 5}", "x: 5 # ca\n"),
        (&[], "{\"x\": .a} * {\"x\": 5} | to_yaml", "x: 5 # ca\n\n"),
        (&[], "{\"x\": .a} * {\"x\": 5} | @yaml", "x: 5 # ca\n\n"),
        (&[], "{\"x\": .a} * {\"x\": 5} | @props", "# ca\nx = 5\n\n"),
        (&[], "{\"x\": .a} * {\"x\": 5} | to_props", "# ca\nx = 5\n\n"),
        (&["-o=json"], "{\"x\": .a} * {\"x\": 5} | @props", "\"# ca\\nx = 5\\n\"\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": null}", "x: null # ca\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": true}", "x: true # ca\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": 1.5}", "x: 1.5 # ca\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": .bare}", "x: 3 # ca\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": .b}", "x: 2 # cb\n"),
        (&[], "{\"x\": .sq} as $v | $v * {\"x\": \"world\"}", "x: 'world' # csq\n"),
        (&["-P"], "{\"x\": .sq} as $v | $v * {\"x\": \"world\"}", "x: world # csq\n"),
        (&[], "{\"x\": .sq} as $v | $v * {\"x\": .ps2}", "x: 'bare' # csq\n"),
        (&[], "{\"x\": .sq} as $v | $v * {\"x\": .dq2}", "x: 'new' # cdq2\n"),
        (&[], "{\"x\": .dq} as $v | $v * {\"x\": .sq2}", "x: \"new\" # cdq\n"),
        (&[], "{\"x\": .ps} as $v | $v * {\"x\": .sq2}", "x: 'new' # cps\n"),
        (&[], "{\"x\": .sq} as $v | $v * {\"x\": 5}", "x: 5 # csq\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": .sq2}", "x: 'new' # ca\n"),
        (&[], "{\"x\": .t1} as $v | $v * {\"x\": 5}", "x: !foo 5 # ct1\n"),
        (&[], "{\"x\": .t1} as $v | $v * {\"x\": .t2}", "x: !foo 2 # ct2\n"),
        (&[], "{\"x\": .t1} as $v | $v * {\"x\": \"str\"}", "x: !foo str # ct1\n"),
        (&[], "{\"x\": .ts} as $v | $v * {\"x\": \"world\"}", "x: !foo 'world' # cts\n"),
        (&[], "{\"x\": .ts} as $v | $v * {\"x\": .ts2}", "x: !foo 'lo' # cts\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": .t2}", "x: !bar 2 # ct2\n"),
        (&[], "{\"x\": .cs} as $v | $v * {\"x\": \"hi\"}", "x: !!str hi # ccs\n"),
        (&[], "{\"x\": .cs} as $v | $v * {\"x\": 5}", "x: 5 # ccs\n"),
        (&[], "{\"x\": .ci} as $v | $v * {\"x\": 5}", "x: !!int 5 # cci\n"),
        (&[], "{\"x\": .ci} as $v | $v * {\"x\": \"hi\"}", "x: hi # cci\n"),
        (&[], "{\"x\": .ns} as $v | $v * {\"x\": 5}", "x: 5 # cns\n"),
        (&[], "{\"x\": .n} as $v | $v * {\"x\": 5}", "x: 5 # cn\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": .n}", "x: ~ # cn\n"),
        (&[], "{\"x\": .lit} as $v | $v * {\"x\": \"foo\\nbar\"}", "x: |-\n  foo\n  bar\n"),
        (&[], "{\"x\": .lit} as $v | $v * {\"x\": 5}", "x: 5\n"),
        (&[], "{\"x\": .anc_a} as $v | $v * {\"x\": 5}", "x: 5 # caa\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": .anc_b}", "x: &ab 2 # cab\n"),
        (&[], "{\"x\": .al_a} as $v | $v * {\"x\": 5}", "x: 5\n"),
        (&[], "{\"x\": .al_a} as $v | $v * {\"x\": .b}", "x: 2 # cb\n"),
        (&[], "({\"x\": .al_a} as $v | $v * {\"x\": .b}) * {\"x\": 5}", "x: 5 # cb\n"),
        (&[], "{\"x\": .nul_s} as $v | $v * {\"x\": .b}", "x: 2 # cb\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": .nul_s}", "x: !!null foo # cnuls\n"),
        (&[], "{\"x\": 1} as $v | $v * {\"x\": .a}", "x: 1 # ca\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": (.a + 1)}", "x: 2 # ca\n"),
        (&[], "{\"x\": .a} as $v | $v * {\"x\": (.b + 0)}", "x: 2 # cb\n"),
        (&[], "({\"x\": .sq} as $v | $v * {\"x\": 5}) * {\"x\": \"fin\"}", "x: fin # csq\n"),
        (&[], "({\"x\": .sq} as $v | $v * {\"x\": 5}) * {\"x\": .dq}", "x: \"lo\" # cdq\n"),
        (&[], "{\"x\": .sq} as $v | $v * {\"x\": .ps2} * {\"x\": \"fin\"}", "x: 'fin' # csq\n"),
        (&[], ".m1 as $v | $v * .m2", "# hk2\nk: 5 # ck1\ns: 'bare' # cs1\nt: !foo 9 # ct1\n"),
        (&[], ".m1 * .m2 | @props", "# hk2 ck1\nk = 5\n\n# cs1\ns = bare\n\n# ct1\nt = 9\n\n"),
        (&[], "{\"x\": .a} * {\"x\": 5} | to_entries", "- key: x\n  value: 5 # ca\n"),
        (&[], "{\"x\": .sq} * {\"x\": \"world\"} | to_entries", "- key: x\n  value: 'world' # csq\n"),
    ])?;
    let bad = "a: 1 # ca\nbad: 9223372036854775808\n";
    let (_, err, code) = run_yq_stdin_with_stderr("{\"x\": .a} * {\"x\": .bad} | to_json", bad, &[])?;
    assert_eq!((code, err.contains("ParseInt")), (1, true));
    let (out, _, code) = run_yq_stdin_with_stderr("{\"x\": .a} * {\"x\": 5} | to_json", bad, &[])?;
    assert_eq!((out.as_str(), code), ("{\n  \"x\": 5\n}\n\n", 0));
    let (out, _, code) = run_yq_stdin_with_stderr("{\"w\": .anc_a, \"x\": .a} as $v | $v * {\"x\": .al_a}", DOC1, &[])?;
    assert_eq!((code, out.contains("w: &aa 1 # caa"), out.contains("x: *aa")), (0, true, true));
    Ok(())
}

#[test]
#[rustfmt::skip]
fn nested_merge_with_wrapped_doc_mapping_6933() -> Result<()> {
    check(DOC2, &[
        (&[], "{\"x\": .m} as $v | $v * {\"x\": {\"k\": .a}}", "x:\n  # hk\n  k: 1 # ca\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n"),
        (&[], "{\"x\": .m} * {\"x\": {\"k\": .a}} | to_yaml", "x:\n  # hk\n  k: 1 # ca\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n\n"),
        (&[], "{\"x\": .m} * {\"x\": {\"k\": .a}} | @yaml", "x:\n  # hk\n  k: 1 # ca\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n\n"),
        (&[], "{\"x\": .m} * {\"x\": {\"k\": .a}} | to_props", "# hk ca\nx.k = 1\n\n# hj cj\nx.j = w\n\n# hp cp\nx.sub.p = 9\n\n"),
        (&[], "{\"x\": .m} * {\"x\": {\"k\": .a}} | @props", "# hk ca\nx.k = 1\n\n# hj cj\nx.j = w\n\n# hp cp\nx.sub.p = 9\n\n"),
        (&[], "{\"x\": .m} as $v | $v * {\"x\": {\"k\": 99}}", "x:\n  # hk\n  k: 99 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n"),
        (&[], "{\"x\": .m} as $v | $v * {\"x\": {\"z\": .a}}", "x:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n  z: 1 # ca\n"),
        (&[], "{\"x\": {\"k\": .a}} as $v | $v * {\"x\": .m}", "x:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n"),
        (&[], "{\"x\": {\"k\": .a}} * {\"x\": .m} | to_props", "# hk ck\nx.k = 5\n\n# hj cj\nx.j = w\n\n# hp cp\nx.sub.p = 9\n\n"),
        (&[], "{\"x\": {\"z\": .a}} as $v | $v * {\"x\": .m}", "x:\n  z: 1 # ca\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n"),
        (&[], "{\"x\": .m} as $v | $v * {\"x\": .m2}", "x:\n  # hk2\n  k: 7 # ck2\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n    q: 10 # cq\n  # hz\n  z: 8 # cz\n"),
        (&[], "{\"x\": .m} * {\"x\": .m2} | to_props", "# hk2 ck2\nx.k = 7\n\n# hj cj\nx.j = w\n\n# hp cp\nx.sub.p = 9\n\n# cq\nx.sub.q = 10\n\n# hz cz\nx.z = 8\n\n"),
        (&[], "{\"x\": .m} as $v | $v * {\"x\": {\"sub\": {\"q\": .a}}}", "x:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n    q: 1 # ca\n"),
        (&[], "{\"x\": .m} * {\"x\": {\"sub\": {\"q\": .a}}} | to_props", "# hk ck\nx.k = 5\n\n# hj cj\nx.j = w\n\n# hp cp\nx.sub.p = 9\n\n# ca\nx.sub.q = 1\n\n"),
        (&[], "{\"a\": {\"b\": .m}} as $v | $v * {\"a\": {\"b\": {\"z\": .a}}}", "a:\n  b:\n    # hk\n    k: 5 # ck\n    # hj\n    \"j\": \"w\" # cj\n    sub: # lsub\n      # hp\n      p: 9 # cp\n    z: 1 # ca\n"),
        (&[], "{\"a\": {\"b\": .m}} * {\"a\": {\"b\": {\"z\": .a}}} | to_props", "# hk ck\na.b.k = 5\n\n# hj cj\na.b.j = w\n\n# hp cp\na.b.sub.p = 9\n\n# ca\na.b.z = 1\n\n"),
        (&[], "{\"x\": .fm} as $v | $v * {\"x\": {\"z\": .a}}", "x: {k: 1, j: 'r', z: 1, # ca\n}\n"),
        (&[], "{\"x\": {\"z\": .a}} as $v | $v * {\"x\": .fm}", "x: {z: 1, # ca\n  k: 1, j: 'r'}\n"),
        (&[], "{\"x\": .fm} * {\"x\": {\"z\": .a}} | to_props", "x.k = 1\nx.j = r\n\n# ca\nx.z = 1\n\n"),
        (&[], "{\"x\": (.m, .m2)} as $v | $v * {\"x\": {\"z\": .a}}", "x:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n  z: 1 # ca\nx:\n  # hk2\n  k: 7 # ck2\n  # hz\n  z: 1 # ca\n  sub:\n    q: 10 # cq\n"),
        (&[], "{(\"x\"): .m} as $v | $v * {\"x\": {\"z\": .a}}", "x:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hp\n    p: 9 # cp\n  z: 1 # ca\n"),
    ])?;
    for filter in ["{\"x\": .al_m} as $v | $v * {\"x\": {\"z\": .a}}", "{\"x\": .nm} as $v | $v * {\"x\": {\"z\": .a}}"] {
        let (out, _, code) = run_yq_stdin_with_stderr(filter, DOC2, &[])?;
        assert_eq!((code, out.contains("z: 1 # ca"), out.contains("# cam")), (0, true, false), "{filter}");
    }
    let bad_doc = "a: 1 # ca\nbad: 9223372036854775808\nm:\n  # hk\n  k: 5 # ck\n  j: 2 # cj\n";
    check(bad_doc, &[
        (&[], "{\"x\": .m} as $v | $v * {\"x\": {\"k\": .a}}", "x:\n  # hk\n  k: 1 # ca\n  j: 2 # cj\n"),
        (&[], "{\"x\": .m, \"y\": .m} as $v | $v * {\"x\": {\"k\": .a}}", "x:\n  # hk\n  k: 1 # ca\n  j: 2 # cj\ny:\n  # hk\n  k: 5 # ck\n  j: 2 # cj\n"),
    ])?;
    check("{\"m\":{\"k\":1}}", &[(&["-p", "json"], "{\"x\": .m} as $v | $v * {\"x\": {\"z\": 2}}", "x:\n  k: 1\n  z: 2\n")])
}
