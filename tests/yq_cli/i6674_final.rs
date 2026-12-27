//! #6674 final slice: `*c`/`*=c` merge presentation, `map(select(c))`/`with_entries(select(c))`
//! container/conversion predicates, and `with_entries(select(...))` over sequences (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

#[rustfmt::skip]
const ROWS: &[(&str, &str, &str)] = &[
    ("a: !foo\n  x: !fx 1 # lx\n  y: 2 # ly\nb:\n  x: 10 # rx\n  z: 3 # rz\n", ".a *c .b", "!!map\nx: !!int 10 # rx\ny: 2 # ly\nz: 3 # rz\n"),
    ("a: !foo\n  x: !fx 1 # lx\nb: !bar\n  x: !bx 2 # rx\n", ".a *c .b", "!bar\nx: !bx 2 # rx\n"),
    ("a:\n  x: !foo '1'\nb:\n  x: 2\n", ".a *c .b", "x: !!int '2'\n"),
    ("a:\n  x: !foo 1\nb:\n  x: x\n", ".a *c .b", "x: x\n"),
    ("a:\n  x: null # ln\nb:\n  x: !bar 2 # rn\n", ".a *nc .b", "x: !bar 2 # rn\n"),
    ("a:\n  x: !foo 1 # ln\nb:\n  x: 2 # rn\n", ".a *nc .b", "x: !foo 1 # ln\n"),
    ("a: !foo {x: 1}\nb: {x: 2}\n", ".a *c .b", "!!map {x: 2}\n"),
    ("a: !foo\n  x: 1\nb:\n  y: 2\n", ".a *nc .b", "!foo\nx: 1\ny: 2\n"),
    ("a: !foo\n  x: !fx 1\nb:\n  x: 2\n  y: 3\n", ".a *?c .b", "!!map\nx: !!int 2\n"),
    ("a: !foo []\nb: [1]\n", ".a *+c .b", "!foo\n- 1\n"),
    ("a: !foo [!i 1, 2]\nb: [10, 20]\n", ".a *dc .b", "!!seq [!!int 10, 20]\n"),
    ("a:\n  !k1 x: 1 # lx\nb:\n  x: 2 # rx\n", ".a *c .b", "!!str x: 2 # rx\n"),
    ("a:\n  !k1 '1': 1\nb:\n  1: 2\n", ".a *c .b", "!!int '1': 2\n"),
    ("!k 5: 1\n", ". *c {\"5\": 2}", "\"5\": 2\n"),
    ("# top\na: !fa 1 # c1\nb: 2 # c2\n", ". *=c {\"a\": 9}", "# top\na: !!int 9 # c1\nb: 2 # c2\n"),
    ("a: !foo\n  x: !fx 1 # lx\n  y: 2\nb:\n  x: 9 # rx\n", ".a *=c .b", "a: !!map\n  x: !!int 9 # rx\n  y: 2\nb:\n  x: 9 # rx\n"),
    ("a: !foo\n  x: !fx 1 # lx\nb:\n  x: 9 # rx\n", ".z = (.a *c .b)", "a: !foo\n  x: !fx 1 # lx\nb:\n  x: 9 # rx\nz: !!map\n  x: !!int 9 # rx\n"),
    ("a: !foo\n  x: !fx 1 # lx\n", ".a |= (. *=c {\"x\": 9})", "a: !!map\n  x: !!int 9 # lx\n"),
    ("a: !foo [!i 1]\nb: [2, 3]\n", ".a *=dc .b", "a: !!seq [!!int 2, 3]\nb: [2, 3]\n"),
    ("a: !foo\n  x: !fx 1 # lx\nb:\n  x: 9 # rx\n", ".a = (.a *c .b)", "a: !foo\n  x: !!int 9 # rx\nb:\n  x: 9 # rx\n"),
    ("a:\n  x: !fx 1 # lx\nb:\n  x: 9 # rx\nz: !!map\n  x: 0\n", ".z = (.a *c .b)", "a:\n  x: !fx 1 # lx\nb:\n  x: 9 # rx\nz: !!map\n  x: !!int 9 # rx\n"),
    ("a:\n  x: 1\nb:\n  x: !bar \"2\"\n", ".a *=c .b", "a:\n  x: !bar \"2\"\nb:\n  x: !bar \"2\"\n"),
    ("a:\n  x: \"1\"\nb:\n  x: !bar 2\n", ".a *=c .b", "a:\n  x: !bar 2\nb:\n  x: !bar 2\n"),
    ("- [1] # a\n- [1, 2] # b\n- \"abc\" # c\n", "map(select(length > 1))", "- [1, 2] # b\n- \"abc\" # c\n"),
    ("- {a: 1} # a\n- {b: 2} # b\n", "map(select(has(\"a\")))", "- {a: 1} # a\n"),
    ("- [1, 2] # a\n- [3] # b\n", "map(select(contains([1])))", "- [1, 2] # a\n"),
    ("- {a: 1} # a\n- {b: 2} # b\n", "map(select((keys | .[0]) == \"a\"))", "- {a: 1} # a\n"),
    ("- \"10\" # ten\n- \"2\" # two\n", "map(select(tonumber > 5))", "- \"10\" # ten\n"),
    ("- 0x10 # hex\n- 16 # dec\n", "map(select(tostring == \"0x10\"))", "- 0x10 # hex\n"),
    ("a: [1, 2] # a\nb: [] # b\n", "with_entries(select((.value | length) > 0))", "a: [1, 2] # a\n"),
    ("1: ~ # one\n2: True # two\n", "with_entries(select((.key | tostring) == \"1\"))", "1: ~ # one\n"),
    ("5\n", "map(select(length > 0))", "5\n"),
    ("- a # c1\n- b # c2\n", "with_entries(select(.key == 99))", "{}\n"),
    ("# header\n---\n- a # c1\n- b # c2\n", "with_entries(select(.key == 1))", "# header\n---\n1: b # c2\n"),
    ("# before 0\n- a # c1\n# before 1\n- b # c2\n# foot\n", "with_entries(select(.key == 1))", "# before 0\n1: b # c2\n# foot\n\n# before 1\n"),
    ("- # dash0\n  x: 1\n- # dash1\n  y: 2\n", "with_entries(select(.key == 1))", "1:\n  # dash1\n  y: 2\n"),
    ("- \n- ~\n- True # t\n- \"q\"\n- 's'\n- !tag 5\n", "with_entries(select(.key != 1))", "0:\n2: True # t\n3: \"q\"\n4: 's'\n5: !tag 5\n"),
    ("# head\n- a # c1\n- b # c2\n", "with_entries(select(.key == 1)) | .z = 3", "# head\n1: b # c2\nz: 3\n"),
    ("m: [a, b] # mc\n", ".m |= with_entries(select(.key == 1))", "m:\n  1: b\n"),
    ("- &x a # c1\n- *x # c2\n", "with_entries(select(.key == 1))", "1: a # c2\n"),
];

#[rustfmt::skip]
const HAZARD_ROWS: &[(&str, &str, &str)] = &[
    ("- !!null [1, 2] # tagged\n- [1, 2] # plain\n", "map(select(length == 2))", "[[1,2]]\n"),
    ("base: &b\n  x: 1\nlist:\n  - <<: *b\n    y: 2 # m\n  - x: 1\n    y: 2 # p\n", ".list | map(select(has(\"x\")))", "[{\"x\":1,\"y\":2}]\n"),
    ("- &x [1] # a\n- *x # b\n", "map(select(length == 1))", "[[1]]\n"),
    ("- [1, 2] # a\n- [1, 2] # b\n", "map(select(tostring == \"[1, 2] # a\"))", "[[1,2]]\n"),
    ("- !foo \"10\" # a\n- !foo \"10\" # b\n", "map(select(tonumber > 5))", "[\"10\",\"10\"]\n"),
    ("- {1: a} # a\n- {1: a} # b\n", "map(select(has(1)))", "[{\"1\":\"a\"},{\"1\":\"a\"}]\n"),
    ("- !!null [1, 2] # a\n- [3, 4] # b\n", "map(select(length > 1) | .[0] = 9)", "[[9,4]]\n"),
    ("\"1\": [1, 2] # first\n1: [1, 2] # second\n", "with_entries(select((.key == \"1\" and (.value | tostring) == \"[1, 2]\") or (.key == 1 and (.value | tostring) == \"[1, 2] # second\")))", "{\"1\":[1,2]}\n"),
];

#[test]
fn mul_c_select_builtins_and_seq_with_entries_6674() -> Result<()> {
    for &(doc, filter, expected) in ROWS {
        assert_eq!(
            run_yq_stdin(filter, doc, &[])?,
            (expected.into(), 0),
            "{filter}"
        );
    }
    for &(doc, filter, expected_json) in HAZARD_ROWS {
        let (yaml, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}: {yaml:?}");
        assert!(!yaml.contains("# first"), "misattributed comment: {yaml:?}");
        assert_eq!(
            run_yq_stdin(".", &yaml, &["-o=json", "-I=0"])?,
            (expected_json.into(), 0),
            "{filter}"
        );
    }
    Ok(())
}
