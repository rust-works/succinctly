//! #6933: document-read mapping operands and first-entry overwrites keep their comments and key
//! presentation in object `+` and unflagged `*`. Every expected output was captured live from
//! pinned yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const DOC: &str = "a: 1 # ca\nb: 2 # cb\nm:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hsub\n    p: 9 # cp\n  sub_fm: {x: 1} # cs_fm\n  empty_k: # cek\nfm: {k: 1, j: 'r'}\nfl: [1, \"2\"] # cfl\nl:\n  - 1 # c0\n  # h1\n  - \"u\"\nem: {} # cem\npf: {k: 1}\nm2:\n  # hk2\n  k: 7 # ck2\n  # hz\n  z: 8 # cz\n# above\nplain_m:\n  u: 1\nanc: &anc\n  ka: 1 # cka\nmerge_m:\n  <<: *anc\n  own: 2 # cown\nm_rep:\n  k: 1\n  k: 2\nak: &ak k\nm_al:\n  *ak : 1 # c1\n";

const DOC2: &str = "m1:\n  # hk1\n  k: 1 # ck1\n  # hq1\n  \"q\": 2 # cq1\n  !t1 tk: 3 # ctk1\n  &ka1 ak: 4 # cak1\n  p: # lp1\n    x: 1\nm2:\n  # hk2\n  \"k\": 10 # ck2\n  'q': 20 # cq2\n  !t2 tk: 30 # ctk2\n  &ka2 !t3 ak: 40 # cak2\n  p: # lp2\n    y: 2\n";

const TAGS: &str = "s1:\n  !!str 1: a\ni1:\n  !!int 1: a\nc1:\n  !custom 1: a\np1:\n  1: b\nq1:\n  \"1\": b\nns:\n  ! c: 1\nt2:\n  !t2 c: 2\nqc:\n  \"c\": 2\nsk:\n  !!str k: 1\nqk:\n  \"k\": 2\nan:\n  &a1 a: 1\npa:\n  a: 2\n";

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
fn doc_mapping_operands_in_add_and_mul_keep_presentation_6933() -> Result<()> {
    check(DOC, &[
        (&[], ".m + {\"y\": .b} | @props", "# hk ck\nk = 5\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n# cb\ny = 2\n\n"),
        (&["-o=json"], ".m + {\"y\": .b} | @props", "\"# hk ck\\nk = 5\\n\\n# hj cj\\nj = w\\n\\n# hsub cp\\nsub.p = 9\\nsub_fm.x = 1\\n\\n# cek\\nempty_k = \\n\\n# cb\\ny = 2\\n\"\n"),
        (&[], "{\"y\": .b} + .m | @props", "# cb\ny = 2\n\n# hk ck\nk = 5\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n"),
        (&[], ".m + .m2 | @props", "# hk ck2\nk = 7\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n# hz cz\nz = 8\n\n"),
        (&[], ".m + {\"k\": 9} | @props", "# hk\nk = 9\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n"),
        (&[], ".m as $v | $v + {\"y\": .b}", "# hk\nk: 5 # ck\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm: {x: 1} # cs_fm\nempty_k: # cek\ny: 2 # cb\n"),
        (&[], ".m as $v | {\"y\": .b} + $v", "y: 2 # cb\n# hk\nk: 5 # ck\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm: {x: 1} # cs_fm\nempty_k: # cek\n"),
        (&[], ".m as $v | $v + {\"k\": 9}", "# hk\nk: 9\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm: {x: 1} # cs_fm\nempty_k: # cek\n"),
        (&[], ".m as $v | $v + {\"empty_k\": null}", "# hk\nk: 5 # ck\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm: {x: 1} # cs_fm\nempty_k: null # cek\n"),
        (&[], ".m + {\"y\": .b} | to_yaml", "# hk\nk: 5 # ck\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm: {x: 1} # cs_fm\nempty_k: # cek\ny: 2 # cb\n\n"),
        (&["-P"], ".m as $v | $v + {\"y\": .b}", "# hk\nk: 5 # ck\n# hj\nj: w # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm:\n  x: 1\nempty_k: # cek\ny: 2 # cb\n"),
        (&["-o=json"], ".m as $v | $v + {\"y\": .b}", "{\n  \"k\": 5,\n  \"j\": \"w\",\n  \"sub\": {\n    \"p\": 9\n  },\n  \"sub_fm\": {\n    \"x\": 1\n  },\n  \"empty_k\": null,\n  \"y\": 2\n}\n"),
        (&[], ".m * {\"y\": .b} | @props", "# hk ck\nk = 5\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n# cb\ny = 2\n\n"),
        (&[], "{\"y\": .b} * .m | @props", "# cb\ny = 2\n\n# hk ck\nk = 5\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n"),
        (&[], "{\"k\": .a} * .m | @props", "# hk ck\nk = 5\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n"),
        (&[], ".m * {\"sub\": {\"q\": .a}} | @props", "# hk ck\nk = 5\n\n# hj cj\nj = w\n\n# hsub cp\nsub.p = 9\n\n# ca\nsub.q = 1\nsub_fm.x = 1\n\n# cek\nempty_k = \n\n"),
        (&[], ".m as $v | $v * {\"sub\": {\"q\": .a}}", "# hk\nk: 5 # ck\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\n  q: 1 # ca\nsub_fm: {x: 1} # cs_fm\nempty_k: # cek\n"),
        (&[], ".m as $v | $v * {\"y\": .b}", "# hk\nk: 5 # ck\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm: {x: 1} # cs_fm\nempty_k: # cek\ny: 2 # cb\n"),
        (&[], ".m as $v | {\"y\": .b} * $v", "y: 2 # cb\n# hk\nk: 5 # ck\n# hj\n\"j\": \"w\" # cj\nsub: # lsub\n  # hsub\n  p: 9 # cp\nsub_fm:\n  x: 1\nempty_k: # cek\n"),
        (&[], ".plain_m + {\"y\": .b} | @props", "u = 1\n\n# cb\ny = 2\n\n"), (&[], ".pf + {\"y\": .b} | @props", "k = 1\n\n# cb\ny = 2\n\n"),
        (&[], ".em + {\"y\": .b} | @props", "# cb\ny = 2\n\n"), (&[], ".merge_m + {\"y\": .b} | length", "3\n"),
        (&[], ".m_al + {\"y\": .b} | length", "2\n"), (&[], "{\"x\": .a} + .m_rep | length", "2\n"),
    ])
}

#[test]
#[rustfmt::skip]
fn first_entry_overwrites_and_two_doc_keys_6933() -> Result<()> {
    check(DOC, &[
        (&[], "{\"x\": .a} + {\"y\": .b, \"x\": .m} | @props", "# hk ck\nx.k = 5\n\n# hj cj\nx.j = w\n\n# hsub cp\nx.sub.p = 9\nx.sub_fm.x = 1\n\n# cek\nx.empty_k = \n\n# cb\ny = 2\n\n"),
        (&[], "{\"x\": .a} + {\"y\": .b, \"x\": .l} | @props", "# c0\nx.0 = 1\n\n# h1\nx.1 = u\n\n# cb\ny = 2\n\n"),
        (&[], "{\"x\": .a} as $v | $v + {\"y\": .b, \"x\": .m}", "x:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hsub\n    p: 9 # cp\n  sub_fm:\n    x: 1\n  empty_k: # cek\ny: 2 # cb\n"),
        (&[], "{\"x\": .a} as $v | $v + {\"y\": .b, \"x\": .fm}", "x:\n  k: 1\n  j: 'r'\ny: 2 # cb\n"),
        (&[], "{\"x\": .a} as $v | $v + {\"y\": .b, \"x\": .fl}", "x: [1, \"2\"] # cfl\ny: 2 # cb\n"),
        (&[], "{\"x\": .a} as $v | $v + {\"y\": .fm}", "x: 1 # ca\ny: {k: 1, j: 'r'}\n"),
        (&[], "{} * {\"x\": .m} | @props", "# hk ck\nx.k = 5\n\n# hj cj\nx.j = w\n\n# hsub cp\nx.sub.p = 9\nx.sub_fm.x = 1\n\n# cek\nx.empty_k = \n\n"),
        (&[], "{\"x\": .a} * {\"x\": .m} | @props", "# hk ck\nx.k = 5\n\n# hj cj\nx.j = w\n\n# hsub cp\nx.sub.p = 9\nx.sub_fm.x = 1\n\n# cek\nx.empty_k = \n\n"),
        (&[], "{} as $v | $v * {\"x\": .m}", "x:\n  # hk\n  k: 5 # ck\n  # hj\n  \"j\": \"w\" # cj\n  sub: # lsub\n    # hsub\n    p: 9 # cp\n  sub_fm:\n    x: 1\n  empty_k: # cek\n"),
        (&[], "{} as $v | $v * {\"x\": .fm}", "x:\n  k: 1\n  j: 'r'\n"),
        (&[], "{} as $v | $v * {\"x\": .em}", "x: {} # cem\n"),
    ])?;
    check(DOC2, &[
        (&[], ".m1 as $v | $v * .m2", "# hk2\n\"k\": 10 # ck2\n# hq1\n\"q\": 20 # cq2\n!t1 tk: 30 # ctk2\n&ka2 !t3 ak: 40 # cak2\np: # lp2\n  x: 1\n  y: 2\n"),
        (&[], ".m1 as $v | $v + .m2", "# hk1\nk: 10 # ck2\n# hq1\n\"q\": 20 # cq2\n!t1 tk: 30 # ctk2\n&ka1 ak: 40 # cak2\np: # lp1\n  y: 2\n"),
        (&[], ".m1 * .m2 | @props", "# hk2 ck2\nk = 10\n\n# hq1 cq2\nq = 20\n\n# ctk2\ntk = 30\n\n# cak2\nak = 40\np.x = 1\np.y = 2\n\n"),
        (&[], ".m1 + .m2 | @props", "# hk1 ck2\nk = 10\n\n# hq1 cq2\nq = 20\n\n# ctk2\ntk = 30\n\n# cak2\nak = 40\np.y = 2\n\n"),
    ])?;
    check(TAGS, &[
        (&[], ".s1 as $v | $v * .p1", "1: b\n"), (&[], ".i1 as $v | $v * .q1", "\"1\": b\n"),
        (&[], ".s1 as $v | $v * {\"1\": \"b\"}", "!!str 1: b\n"), (&[], ".i1 as $v | $v * {\"1\": \"b\"}", "\"1\": b\n"),
        (&[], ".c1 as $v | $v * .p1", "!custom 1: b\n"), (&[], ".c1 as $v | $v * {\"1\": \"b\"}", "!custom 1: b\n"),
        (&[], ".ns as $v | $v * .t2", "!t2 c: 2\n"), (&[], ".ns as $v | $v * .qc", "\"c\": 2\n"),
        (&[], ".sk as $v | $v * .qk", "!!str k: 2\n"), (&[], ".an as $v | $v * .pa", "a: 2\n"),
        (&[], ".an as $v | $v * {\"a\": 2}", "a: 2\n"), (&[], ".an as $v | $v + {\"a\": 2}", "&a1 a: 2\n"),
    ])?;
    check("m:\n  \"j\": 1\n", &[(&[], ".m as $v | $v + {\"j\": 2}", "\"j\": 2\n")])?;
    check("m.k = v\n", &[(&["-p", "props"], ".m as $v | $v + {\"y\": 2}", "k: v\ny: 2\n")])?;
    check("arr:\n  # eh\n  - 1 # el\nm:\n  # hk\n  k: 5\n", &[(&[], ".m as $v | $v + {\"k\": .arr[0]}", "# hk\nk: 1 # el\n# eh\n")])?;
    check("m1:\n  a: 1\n  # fa1\n\n  b: 2\nm2:\n  a: 10\n  # fa2\n\n  b: 20\n", &[(&[], ".m1 as $v | $v * .m2", "a: 10\n# fa2\n\nb: 20\n")])?;
    for expr in ["(.m1 as $v | $v * .m2) * .m3", ".m1 as $v | $v * (.m2 * .m3)"] {
        let (out, _, code) = run_yq_stdin_with_stderr(expr, "m1:\n  # hk1\n  k: 1\nm2:\n  # hk2\n  \"k\": 2\nm3:\n  'k': 3\n", &[])?;
        assert_eq!((code, out.contains("# hk1"), out.contains("'k'")), (0, false, false));
    }
    Ok(())
}
