//! #9474: `--split-exp` reads each result's own `di`, `fi` and `filename` for nodes below a
//! document's root, across filtered or empty earlier documents, across writes and presentation
//! shortcuts, and for mixed attached and freshly built values on both the per-file and `--eval-all`
//! routes. Every row was captured live from yq v4.53.3.

use std::process::{Command, Stdio};

use anyhow::Result;

const FILES: &[(&str, &str)] = &[
    ("in.yaml", "l: [1]\n---\nl: [2, 3]\n"),
    ("a.yaml", "a: 1\nl: [1]\n---\na: 2\nl: [2, 3]\n"),
    ("b.yaml", "a: 3\nl: [4]\n---\na: 4\nl: [5]\n"),
    ("nested.yaml", "a:\n  b: [1]\n---\na:\n  b: [2, 3]\n"),
    ("sel1.yaml", "k: 1\nl: [10]\n---\nk: 2\nl: [20, 30]\n"),
    ("sel2.yaml", "k: 1\nl: [40]\n---\nk: 2\nl: [50]\n"),
    ("emptylist1.yaml", "l: []\n---\nl: [2, 3]\n"),
    ("emptylist2.yaml", "l: []\n---\nl: [4]\n"),
    ("mid.yaml", "l: [1]\n---\n\n---\nl: [2]\n"),
    ("midnull.yaml", "l: [1]\n---\nnull\n---\nl: [2]\n"),
    ("alt1.yaml", "a: 1\n---\nz: 2\n"),
    ("alt2.yaml", "b: 3\n---\nz: 4\n"),
    ("arr1.yaml", "[2, 1]\n---\n[4, 3]\n"),
    ("arr2.yaml", "[6, 5]\n"),
    ("map1.yaml", "[]\n---\n- 1\n"),
    ("map2.yaml", "[]\n---\n- 2\n"),
    ("objs.yaml", "l: [{a: 1}]\n---\nl: [{a: 2}, {a: 3}]\n"),
    ("par1.yaml", "a: 0\nb: 2\n---\na: 0\nb: 3\n"),
    ("par2.yaml", "a: 0\nb: 4\n"),
    ("p.yaml", "a: {x: 1}\n---\na: {x: 2}\n"),
    ("p2.yaml", "a: {x: 3}\n"),
    ("al.yaml", "a: &x [1, 2]\nb: *x\n---\na: &y [3, 4]\nb: *y\n"),
    ("al2.yaml", "a: &z [5, 6]\nb: *z\n"),
    ("scalar1.yaml", "1\n---\n2\n"),
    ("scalar2.yaml", "3\n"),
    ("one.yaml", "a: 1\n"),
    ("empty.yaml", ""),
];

/// `(flags, filter, input files, files written with their contents)`.
type Row = (
    &'static [&'static str],
    &'static str,
    &'static [&'static str],
    &'static [(&'static str, &'static str)],
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    // Issue #9474 exact repro (YAML and JSON).
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".l[]", &["in.yaml"], &[("d0-0.yml", "1\n"), ("d1-1.yml", "---\n2\n"), ("d1-2.yml", "3\n")]),
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)", "-o=json", "-I=0"], ".l[]", &["in.yaml"], &[("d0-0.json", "1\n"), ("d1-1.json", "2\n"), ("d1-2.json", "3\n")]),
    // Nested navigation and recursive descent.
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".a.b[]", &["nested.yaml"], &[("d0-0.yml", "1\n"), ("d1-1.yml", "---\n2\n"), ("d1-2.yml", "3\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".. | select(tag == \"!!int\")", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-0-1.yml", "1\n"), ("fa.yaml-0-1-2.yml", "---\n2\n"), ("fa.yaml-0-1-3.yml", "2\n"), ("fa.yaml-0-1-4.yml", "3\n"), ("fb.yaml-1-0-5.yml", "---\n3\n"), ("fb.yaml-1-0-6.yml", "---\n4\n"), ("fb.yaml-1-1-7.yml", "---\n4\n"), ("fb.yaml-1-1-8.yml", "---\n5\n")]),
    (&["ea", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".. | select(tag == \"!!int\")", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-0-1.yml", "1\n"), ("fa.yaml-0-1-2.yml", "---\n2\n"), ("fa.yaml-0-1-3.yml", "2\n"), ("fa.yaml-0-1-4.yml", "3\n"), ("fb.yaml-1-0-5.yml", "---\n3\n"), ("fb.yaml-1-0-6.yml", "---\n4\n"), ("fb.yaml-1-1-7.yml", "---\n4\n"), ("fb.yaml-1-1-8.yml", "---\n5\n")]),
    // Filtered-out and empty earlier documents preserve real document indices.
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "select(.k == 2)", &["sel1.yaml", "sel2.yaml"], &[("fsel1.yaml-0-1-0.yml", "k: 2\nl: [20, 30]\n"), ("fsel2.yaml-1-1-1.yml", "---\nk: 2\nl: [50]\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "select(.k == 2) | .l[]", &["sel1.yaml", "sel2.yaml"], &[("fsel1.yaml-0-1-0.yml", "20\n"), ("fsel1.yaml-0-1-1.yml", "30\n"), ("fsel2.yaml-1-1-2.yml", "---\n50\n")]),
    (&["ea", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "select(.k == 2) | .l[]", &["sel1.yaml", "sel2.yaml"], &[("fsel1.yaml-0-1-0.yml", "20\n"), ("fsel1.yaml-0-1-1.yml", "30\n"), ("fsel2.yaml-1-1-2.yml", "---\n50\n")]),
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".l[] | select(. > 1)", &["in.yaml"], &[("d1-0.yml", "2\n"), ("d1-1.yml", "3\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[]", &["emptylist1.yaml", "emptylist2.yaml"], &[("femptylist1.yaml-0-1-0.yml", "2\n"), ("femptylist1.yaml-0-1-1.yml", "3\n"), ("femptylist2.yaml-1-1-2.yml", "---\n4\n")]),
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".l[]", &["mid.yaml"], &[("d0-0.yml", "1\n"), ("d2-1.yml", "---\n2\n")]),
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".l[]", &["midnull.yaml"], &[("d0-0.yml", "1\n"), ("d2-1.yml", "---\n2\n")]),
    // Multi-file navigation and arithmetic.
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[]", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-1.yml", "---\n2\n"), ("fa.yaml-0-1-2.yml", "3\n"), ("fb.yaml-1-0-3.yml", "---\n4\n"), ("fb.yaml-1-1-4.yml", "---\n5\n")]),
    (&["ea", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[]", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-1.yml", "---\n2\n"), ("fa.yaml-0-1-2.yml", "3\n"), ("fb.yaml-1-0-3.yml", "---\n4\n"), ("fb.yaml-1-1-4.yml", "---\n5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[] | . + 1", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "2\n"), ("fa.yaml-0-1-1.yml", "---\n3\n"), ("fa.yaml-0-1-2.yml", "4\n"), ("fb.yaml-1-0-3.yml", "---\n5\n"), ("fb.yaml-1-1-4.yml", "---\n6\n")]),
    (&["ea", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[] | . + 1", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "2\n"), ("fa.yaml-0-1-1.yml", "---\n3\n"), ("fa.yaml-0-1-2.yml", "4\n"), ("fb.yaml-1-0-3.yml", "---\n5\n"), ("fb.yaml-1-1-4.yml", "---\n6\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ". + 1", &["scalar1.yaml", "scalar2.yaml"], &[("fscalar1.yaml-0-0-0.yml", "2\n"), ("fscalar1.yaml-0-1-1.yml", "---\n3\n"), ("fscalar2.yaml-1-0-2.yml", "---\n4\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "1 + .l[]", &["a.yaml", "b.yaml"], &[("f-0-0-0.yml", "2\n"), ("f-0-0-1.yml", "3\n"), ("f-0-0-2.yml", "4\n"), ("f-0-0-3.yml", "5\n"), ("f-0-0-4.yml", "6\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "null + .l[]", &["a.yaml", "b.yaml"], &[("f-0-0-0.yml", "1\n"), ("f-0-0-1.yml", "2\n"), ("f-0-0-2.yml", "3\n"), ("f-0-0-3.yml", "4\n"), ("f-0-0-4.yml", "5\n")]),
    // Constructed values: root vs child replacement and object construction.
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "[.l[]]", &["a.yaml", "b.yaml"], &[("f-0-0-0.yml", "- 1\n"), ("f-0-0-1.yml", "- 2\n- 3\n"), ("f-0-0-2.yml", "- 4\n"), ("f-0-0-3.yml", "- 5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l | [.]", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "- [1]\n"), ("fa.yaml-0-1-1.yml", "---\n- [2, 3]\n"), ("fb.yaml-1-0-2.yml", "---\n- [4]\n"), ("fb.yaml-1-1-3.yml", "---\n- [5]\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "{\"x\": .l[]}", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "x: 1\n"), ("fa.yaml-0-1-1.yml", "---\nx: 2\n"), ("fa.yaml-0-1-2.yml", "x: 3\n"), ("fb.yaml-1-0-3.yml", "---\nx: 4\n"), ("fb.yaml-1-1-4.yml", "---\nx: 5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[] | {\"x\": .}", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "x: 1\n"), ("fa.yaml-0-1-1.yml", "---\nx: 2\n"), ("fa.yaml-0-1-2.yml", "x: 3\n"), ("fb.yaml-1-0-3.yml", "---\nx: 4\n"), ("fb.yaml-1-1-4.yml", "---\nx: 5\n")]),
    (&["ea", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[] | {\"x\": .}", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "x: 1\n"), ("fa.yaml-0-1-1.yml", "---\nx: 2\n"), ("fa.yaml-0-1-2.yml", "x: 3\n"), ("fb.yaml-1-0-3.yml", "---\nx: 4\n"), ("fb.yaml-1-1-4.yml", "---\nx: 5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "{}", &["a.yaml", "b.yaml"], &[("f-0-0-0.yml", "{}\n"), ("f-0-0-1.yml", "{}\n"), ("f-0-0-2.yml", "{}\n"), ("f-0-0-3.yml", "{}\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "length", &["a.yaml", "b.yaml"], &[("f-0-0-0.yml", "2\n"), ("f-0-0-1.yml", "2\n"), ("f-0-0-2.yml", "2\n"), ("f-0-0-3.yml", "2\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l | length", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-1.yml", "---\n2\n"), ("fb.yaml-1-0-2.yml", "---\n1\n"), ("fb.yaml-1-1-3.yml", "---\n1\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "tostring", &["scalar1.yaml", "scalar2.yaml"], &[("f-0-0-0.yml", "1\n"), ("f-0-0-1.yml", "2\n"), ("f-0-0-2.yml", "3\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a | tostring", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-1.yml", "---\n2\n"), ("fb.yaml-1-0-2.yml", "---\n3\n"), ("fb.yaml-1-1-3.yml", "---\n4\n")]),
    // Mixed attached and detached/fresh results (including doc 0 of file 0).
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[], \"lit\"", &["a.yaml", "b.yaml"], &[("f-0-0-1.yml", "lit\n"), ("f-0-0-4.yml", "---\nlit\n"), ("f-0-0-6.yml", "lit\n"), ("f-0-0-8.yml", "---\nlit\n"), ("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-2.yml", "---\n2\n"), ("fa.yaml-0-1-3.yml", "3\n"), ("fb.yaml-1-0-5.yml", "---\n4\n"), ("fb.yaml-1-1-7.yml", "---\n5\n")]),
    (&["ea", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[], \"lit\"", &["a.yaml", "b.yaml"], &[("f-0-0-5.yml", "---\nlit\n"), ("f-0-0-6.yml", "lit\n"), ("f-0-0-7.yml", "lit\n"), ("f-0-0-8.yml", "lit\n"), ("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-1.yml", "---\n2\n"), ("fa.yaml-0-1-2.yml", "3\n"), ("fb.yaml-1-0-3.yml", "---\n4\n"), ("fb.yaml-1-1-4.yml", "---\n5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "\"lit\", .a", &["one.yaml"], &[("f-0-0-0.yml", "lit\n"), ("fone.yaml-0-0-1.yml", "1\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".z // \"lit\"", &["alt1.yaml", "alt2.yaml"], &[("f-0-0-0.yml", "lit\n"), ("f-0-0-2.yml", "---\nlit\n"), ("falt1.yaml-0-1-1.yml", "---\n2\n"), ("falt2.yaml-1-1-3.yml", "---\n4\n")]),
    (&["ea", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".z // \"lit\"", &["alt1.yaml", "alt2.yaml"], &[("f-0-0-0.yml", "lit\n"), ("f-0-0-1.yml", "lit\n"), ("f-0-0-2.yml", "lit\n"), ("f-0-0-3.yml", "lit\n"), ("f-0-0-5.yml", "---\nlit\n"), ("f-0-0-6.yml", "lit\n"), ("f-0-0-7.yml", "lit\n"), ("f-0-0-8.yml", "lit\n"), ("falt1.yaml-0-1-4.yml", "---\n2\n"), ("falt2.yaml-1-1-9.yml", "---\n4\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "map(.)", &["map1.yaml", "map2.yaml"], &[("f-0-0-1.yml", "- 1\n"), ("f-0-0-3.yml", "- 2\n"), ("fmap1.yaml-0-0-0.yml", "[]\n"), ("fmap2.yaml-1-0-2.yml", "---\n[]\n")]),
    // Writes and presentation-preserving shortcuts.
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a = 9 | .l[]", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-1.yml", "---\n2\n"), ("fa.yaml-0-1-2.yml", "3\n"), ("fb.yaml-1-0-3.yml", "---\n4\n"), ("fb.yaml-1-1-4.yml", "---\n5\n")]),
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".l[] | .x = 1", &["objs.yaml"], &[("d0-0.yml", "{a: 1, x: 1}\n"), ("d1-1.yml", "---\n{a: 2, x: 1}\n"), ("d1-2.yml", "{a: 3, x: 1}\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "del(.a) | .l[]", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "1\n"), ("fa.yaml-0-1-1.yml", "---\n2\n"), ("fa.yaml-0-1-2.yml", "3\n"), ("fb.yaml-1-0-3.yml", "---\n4\n"), ("fb.yaml-1-1-4.yml", "---\n5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[0:1]", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "- 1\n"), ("fa.yaml-0-1-1.yml", "---\n- 2\n"), ("fb.yaml-1-0-2.yml", "---\n- 4\n"), ("fb.yaml-1-1-3.yml", "---\n- 5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".[0:1]", &["arr1.yaml", "arr2.yaml"], &[("f-0-0-0.yml", "- 2\n"), ("f-0-0-1.yml", "- 4\n"), ("f-0-0-2.yml", "- 6\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l | reverse", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "[1]\n"), ("fa.yaml-0-1-1.yml", "---\n[3, 2]\n"), ("fb.yaml-1-0-2.yml", "---\n[4]\n"), ("fb.yaml-1-1-3.yml", "---\n[5]\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "reverse", &["arr1.yaml", "arr2.yaml"], &[("f-0-0-0.yml", "[1, 2]\n"), ("f-0-0-1.yml", "[3, 4]\n"), ("f-0-0-2.yml", "[5, 6]\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[0:1] | reverse", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "- 1\n"), ("fa.yaml-0-1-1.yml", "---\n- 2\n"), ("fb.yaml-1-0-2.yml", "---\n- 4\n"), ("fb.yaml-1-1-3.yml", "---\n- 5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l[0:1] | .[0] = 9", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "- 9\n"), ("fa.yaml-0-1-1.yml", "---\n- 9\n"), ("fb.yaml-1-0-2.yml", "---\n- 9\n"), ("fb.yaml-1-1-3.yml", "---\n- 9\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".[0:1] | .[0] = 9", &["arr1.yaml", "arr2.yaml"], &[("f-0-0-0.yml", "- 9\n"), ("f-0-0-1.yml", "- 9\n"), ("f-0-0-2.yml", "- 9\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "[.l[]] | .[]", &["a.yaml", "b.yaml"], &[("f-0-0-0.yml", "1\n"), ("f-0-0-1.yml", "2\n"), ("f-0-0-2.yml", "3\n"), ("f-0-0-3.yml", "4\n"), ("f-0-0-4.yml", "5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".l | [.] | .[]", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "[1]\n"), ("fa.yaml-0-1-1.yml", "---\n[2, 3]\n"), ("fb.yaml-1-0-2.yml", "---\n[4]\n"), ("fb.yaml-1-1-3.yml", "---\n[5]\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "[.l[]] | sort", &["a.yaml", "b.yaml"], &[("f-0-0-0.yml", "- 1\n"), ("f-0-0-1.yml", "- 2\n- 3\n"), ("f-0-0-2.yml", "- 4\n"), ("f-0-0-3.yml", "- 5\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".. | select(tag == \"!!seq\") | .[0] = 9", &["a.yaml", "b.yaml"], &[("fa.yaml-0-0-0.yml", "[9]\n"), ("fa.yaml-0-1-1.yml", "---\n[9, 3]\n"), ("fb.yaml-1-0-2.yml", "---\n[9]\n"), ("fb.yaml-1-1-3.yml", "---\n[9]\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a = 1 | .b | parent", &["par1.yaml", "par2.yaml"], &[("fpar1.yaml-0-0-0.yml", "a: 1\nb: 2\n"), ("fpar1.yaml-0-1-1.yml", "---\na: 1\nb: 3\n"), ("fpar2.yaml-1-0-2.yml", "---\na: 1\nb: 4\n")]),
    // Re-indexed sub-evaluations (`split_write_then_parent` and `evaluate_alias_write_remainder`)
    // must not overwrite `DOM_ORIGINS` with the synthetic 1-doc index's `document: 0`.
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".a | .x = 9 | parent", &["p.yaml"], &[("d0-0.yml", "a: {x: 9}\n"), ("d1-1.yml", "---\na: {x: 9}\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a | .x = 9 | parent", &["p.yaml", "p2.yaml"], &[("fp.yaml-0-0-0.yml", "a: {x: 9}\n"), ("fp.yaml-0-1-1.yml", "---\na: {x: 9}\n"), ("fp2.yaml-1-0-2.yml", "---\na: {x: 9}\n")]),
    (&["--split-exp=\"d\" + (di | tostring) + \"-\" + ($index | tostring)"], ".a[0] = 9 | .b[]", &["al.yaml"], &[("d0-0.yml", "9\n"), ("d0-1.yml", "2\n"), ("d1-2.yml", "---\n9\n"), ("d1-3.yml", "4\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a[0] = 9 | .b[]", &["al.yaml", "al2.yaml"], &[("fal.yaml-0-0-0.yml", "9\n"), ("fal.yaml-0-0-1.yml", "2\n"), ("fal.yaml-0-1-2.yml", "---\n9\n"), ("fal.yaml-0-1-3.yml", "4\n"), ("fal2.yaml-1-0-4.yml", "---\n9\n"), ("fal2.yaml-1-0-5.yml", "---\n6\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a[0] = 9 | .b[] | . + 1", &["al.yaml", "al2.yaml"], &[("fal.yaml-0-0-0.yml", "10\n"), ("fal.yaml-0-0-1.yml", "3\n"), ("fal.yaml-0-1-2.yml", "---\n10\n"), ("fal.yaml-0-1-3.yml", "5\n"), ("fal2.yaml-1-0-4.yml", "---\n10\n"), ("fal2.yaml-1-0-5.yml", "---\n7\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a[0] = 9 | .a | length", &["al.yaml", "al2.yaml"], &[("fal.yaml-0-0-0.yml", "2\n"), ("fal.yaml-0-1-1.yml", "---\n2\n"), ("fal2.yaml-1-0-2.yml", "---\n2\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".a[0] = 9 | length", &["al.yaml", "al2.yaml"], &[("f-0-0-0.yml", "2\n"), ("f-0-0-1.yml", "2\n"), ("f-0-0-2.yml", "2\n")]),
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], "keys | . style=\"flow\"", &["par1.yaml", "par2.yaml"], &[("f-0-0-0.yml", "[a, b]\n"), ("f-0-0-1.yml", "[a, b]\n"), ("f-0-0-2.yml", "[a, b]\n")]),
    // Empty file and null input.
    (&["--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".", &["empty.yaml"], &[("f-0-0-0.yml", "\n")]),
    (&["-n", "--split-exp=\"f\" + filename + \"-\" + fi + \"-\" + di + \"-\" + $index"], ".", &[], &[("f-0-0-0.yml", "\n")]),
];

#[test]
fn split_exp_reads_each_results_origin_9474() -> Result<()> {
    let mut wrong = Vec::new();
    for (flags, filter, inputs, expected) in ROWS {
        let dir = tempfile::tempdir()?;
        for (name, text) in FILES.iter().filter(|(name, _)| inputs.contains(name)) {
            std::fs::write(dir.path().join(name), text)?;
        }
        let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .arg("yq")
            .args(*flags)
            .arg(filter)
            .args(*inputs)
            .current_dir(dir.path())
            .stdin(Stdio::null())
            .output()?;
        let mut written = Vec::new();
        for entry in std::fs::read_dir(dir.path())? {
            let name = entry?.file_name().to_string_lossy().into_owned();
            if !inputs.contains(&name.as_str()) {
                let text = std::fs::read_to_string(dir.path().join(&name))?;
                written.push((name, text));
            }
        }
        written.sort();
        let same = written.len() == expected.len()
            && written
                .iter()
                .zip(*expected)
                .all(|((name, text), want)| (name.as_str(), text.as_str()) == *want);
        if !same || output.status.code() != Some(0) || !output.stdout.is_empty() {
            wrong.push(format!(
                "{flags:?} {filter} {inputs:?}\n  yq:   {expected:?}\n  ours: {:?} {written:?} {}",
                output.status.code(),
                String::from_utf8_lossy(&output.stderr)
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
