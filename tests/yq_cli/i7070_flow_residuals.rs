//! #7070 (residual flow-style and append-style shapes):
//!
//! - Assignments whose right side is a `+` or `*` merge (`.c = .a + null`, `.c = .a + .absent`,
//!   `.c = .a * null`, `.c = (.a + "z")`, `.c = .m + .absent`, `.c = .m + .n`, `.c += .a + null`)
//!   carry the merged container's flow style, comments, and element quoting onto the target instead
//!   of printing a plain block sequence or mapping.
//! - An empty flow sequence `[]` or mapping `{}` grown by `+`, `*`, or `= .a + ...` (`.a + ["z"]`,
//!   `.a + {"k": 1}`, `.a + .b`, `.a = .a + "z"`, `.a = .a + ["z"]`, `.a = .a * {"k": 1}`,
//!   `.a = (.a + ["z"]) + ["w"]`, `[] + ["z"]`) becomes block-styled, as in yq v4.53.3; before,
//!   `.a + ["z"]` and `.a = .a + "z"` kept the empty container's flow style (`[z]`).
//! - A construction whose `+` operand reads an absent mapping key (`[.m + .z]`, `{"k": (.m + .z)}`,
//!   `[.i + .z]`) keeps the other operand's flow style and comments, as yq's read-only arithmetic
//!   context treats the absent key as empty rather than a real `null`.
//!
//! Every row in [`ROWS`] was verified live against yq v4.53.3.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// `(document, flags, filter, yq v4.53.3 output)`, each with exit status 0.
#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    // 1. Assignments copying `+` / `*` results
    ("a: ['dog']\n", &[], ".c = .a + null", "a: ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c = .a + .absent", "a: ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c = .a * null", "a: ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c = null + .a", "a: ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c = .absent + .a", "a: ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c = (.a + \"z\")", "a: ['dog']\nc: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".c = .a + \"z\"", "a: ['dog']\nc: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".c = .a + [\"z\"]", "a: ['dog']\nc: ['dog', z]\n"),
    ("a: ['dog']\n", &[], ".c = (.a + \"z\") + \"w\"", "a: ['dog']\nc: ['dog', 'z', 'w']\n"),
    ("a: ['dog']\n", &[], ".c = (.a + .absent) + \"z\"", "a: ['dog']\nc: ['dog', 'z']\n"),
    ("a: [\"dog\"]\n", &[], ".c = .a + \"z\"", "a: [\"dog\"]\nc: [\"dog\", \"z\"]\n"),
    ("a: [x, 'y']\n", &[], ".c = .a + \"z\"", "a: [x, 'y']\nc: [x, 'y', z]\n"),
    ("a: ['dog'] # ac\n", &[], ".c = .a + null", "a: ['dog'] # ac\nc: ['dog'] # ac\n"),
    ("a: ['dog'] # ac\n", &[], ".c = .a + \"z\"", "a: ['dog'] # ac\nc: ['dog', 'z'] # ac\n"),
    ("a: &anc ['dog']\n", &[], ".c = .a + null", "a: &anc ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\nc: &canc [1]\n", &[], ".c = .a + null", "a: ['dog']\nc: &canc ['dog']\n"),
    ("a: ['dog']\nc: [1] # cc\n", &[], ".c = .a + \"z\"", "a: ['dog']\nc: ['dog', 'z'] # cc\n"),
    ("a: ['dog']\nc: 99 # cc\n", &[], ".c = .a + null", "a: ['dog']\nc: ['dog'] # cc\n"),
    ("a: ['dog']\nc: []\n", &[], ".c = .a + \"z\"", "a: ['dog']\nc: ['dog', 'z']\n"),
    ("a: ['dog']\nc: !!seq\n  - 1\n", &[], ".c = .a + null", "a: ['dog']\nc: !!seq\n  - 'dog'\n"),
    ("a: ['dog']\nc: !foo [1]\n", &[], ".c = .a + null", "a: ['dog']\nc: !foo ['dog']\n"),
    ("a:\n  - 'dog' # c\n", &[], ".c = .a + null", "a:\n  - 'dog' # c\nc:\n  - 'dog' # c\n"),
    ("a:\n  - 'dog' # c\n", &[], ".c = .a + \"z\"", "a:\n  - 'dog' # c\nc:\n  - 'dog' # c\n  - 'z'\n"),
    ("a:\n  - |\n    blk\n", &[], ".a + \"z\"", "- |\n  blk\n- |-\n  z\n"),
    ("a:\n  - |\n    blk\n", &[], ".c = .a + \"z\"", "a:\n  - |\n    blk\nc:\n  - |\n    blk\n  - |-\n    z\n"),
    ("a:\n  - >\n    fold\n", &[], ".a + \"z\"", "- >\n  fold\n\n- >-\n  z\n"),
    ("a:\n  - >\n    fold\n", &[], ".c = .a + \"z\"", "a:\n  - >\n    fold\n\nc:\n  - >\n    fold\n\n  - >-\n    z\n"),
    ("a: ['dog']\n", &[], ".x.c = .a + null", "a: ['dog']\nx:\n  c: ['dog']\n"),
    ("a: ['dog']\n", &[], "(.c, .d) = .a + null", "a: ['dog']\nc: ['dog']\nd: ['dog']\n"),
    ("a: ['dog']\n", &[], "(.c, .d) = .a + \"z\"", "a: ['dog']\nc: ['dog', 'z']\nd: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".c = .a + null | .d = .a + \"z\"", "a: ['dog']\nc: ['dog']\nd: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".c = .a + null | .d = .c + \"z\"", "a: ['dog']\nc: ['dog']\nd: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".c = .a + \"z\" | .a = [1]", "a: [1]\nc: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".a += \"x\" | .c = .a + null", "a: ['dog', 'x']\nc: ['dog', 'x']\n"),
    ("a: ['dog']\n", &[], ".a = .a + \"z\" | .c = .a + null", "a: ['dog', 'z']\nc: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".a += \"x\" | .c = .a + null | .a = [1]", "a: [1]\nc: ['dog', 'x']\n"),
    ("a: ['dog']\n", &[], ".b = 1 | .c = .a + \"z\" | .a = [1]", "a: [1]\nb: 1\nc: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".b = 1 | .c = .a + null | .a[0] = \"cat\"", "a: ['cat']\nb: 1\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".b = 1 | .c = .a + null | .a = [\"dog\"]", "a: [dog]\nb: 1\nc: ['dog']\n"),
    ("a: ['dog']\nb: 1\n", &[], "del(.b) | .c = .a + null", "a: ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c = .a + .absent | .d = .c", "a: ['dog']\nc: ['dog']\nd: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c = .a + null | .c = 9", "a: ['dog']\nc: 9\n"),
    ("a: ['dog']\n", &[], ".c = .a + null | .c", "['dog']\n"),
    ("a: ['dog']\n", &[], ".c = (.a + \"z\") | .c", "['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".c += .a + null", "a: ['dog']\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".c += .a + \"z\"", "a: ['dog']\nc: ['dog', 'z']\n"),
    ("a: ['dog']\n", &[], ".b = 1 | .c += .a + null", "a: ['dog']\nb: 1\nc: ['dog']\n"),
    ("a: ['dog']\n", &[], ".b = 1 | .c += .a + null | .d = 2", "a: ['dog']\nb: 1\nc: ['dog']\nd: 2\n"),
    ("a: [x]\nc: [1]\n", &[], ".c += .a + null", "a: [x]\nc: [1, x]\n"),
    ("a: [&x 'dog']\n", &[], ".a = .a + \"z\"", "a: [&x 'dog', 'z']\n"),
    ("a: [&x 'dog']\nb: *x\n", &[], ".a = null + .a", "a: [&x 'dog']\nb: *x\n"),
    ("a: [&x 'dog']\nb: *x\n", &[], ".a = .absent + .a", "a: [&x 'dog']\nb: *x\n"),
    ("a: [&x 'dog']\nb: *x\n", &[], ".a = (.a + [\"z\"]) + [\"w\"]", "a: [&x 'dog', z, w]\nb: *x\n"),
    ("m:\n  x: 1\n  y: 2\n# foot\n", &[], ".c = (.m | omit([\"x\"])) + .absent", "m:\n  x: 1\n  y: 2\n# foot\n\nc:\n  y: 2\n"),
    ("a: ['dog']\n", &["-P"], ".c = .a + null", "a:\n  - dog\nc:\n  - dog\n"),
    ("a: ['dog']\n", &["-P"], ".c = .a + \"z\"", "a:\n  - dog\nc:\n  - dog\n  - z\n"),
    ("m: {x: 1, y: [2]}\n", &[], ".c = .m + .absent", "m: {x: 1, y: [2]}\nc: {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], ".c = .m * null", "m: {x: 1, y: [2]}\nc: {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], ".c = null + .m", "m: {x: 1, y: [2]}\nc: {x: 1, y: [2]}\n"),
    ("m: {x: 1}\nn: {y: 2}\n", &[], ".c = .m + .n", "m: {x: 1}\nn: {y: 2}\nc: {x: 1, y: 2}\n"),
    ("m: {x: 1}\nn: {y: 2}\n", &[], ".c = .m * .n", "m: {x: 1}\nn: {y: 2}\nc: {x: 1, y: 2}\n"),
    ("m: {x: 1}\n", &[], ".c = .m + {\"y\": 2}", "m: {x: 1}\nc: {x: 1, y: 2}\n"),
    ("a: ['dog']\nb: ['cat']\n", &[], ".c = .a + .b", "a: ['dog']\nb: ['cat']\nc: ['dog', 'cat']\n"),
    // 2. Empty flow sequences and mappings grown by `+` / `*` / `=`
    ("", &["-n"], "[] + [\"z\"]", "- z\n"),
    ("a: []\n", &[], ".a + [\"z\"]", "- z\n"),
    ("a: []\n", &[], "[.a + [\"z\"]]", "- - z\n"),
    ("a: []\n", &[], "{\"k\": (.a + [\"z\"])}", "k:\n  - z\n"),
    ("a: []\n", &[], ".a + [1, 2]", "- 1\n- 2\n"),
    ("a: []\n", &[], ".a + []", "[]\n"),
    ("a: []\n", &[], ".a + null", "[]\n"),
    ("a: []\n", &[], ".a + {\"k\": 1}", "- k: 1\n"),
    ("a: []\nm: {x: 1}\n", &[], ".a + .m", "- {x: 1}\n"),
    ("a: []\n", &[], ".c = .a + {\"k\": 1}", "a: []\nc:\n  - k: 1\n"),
    ("a: []\nm: {x: 1}\n", &[], ".c = .a + .m", "a: []\nm: {x: 1}\nc:\n  - {x: 1}\n"),
    ("a: &anc []\n", &[], ".a + {\"k\": 1}", "&anc\n- k: 1\n"),
    ("a: [] # ac\n", &[], ".a + {\"k\": 1}", "- k: 1\n"),
    ("a: []\n", &[], ".a = .a + {\"k\": 1}", "a:\n  - k: 1\n"),
    ("a: []\n", &[], ".a = .a + \"z\"", "a:\n  - z\n"),
    ("a: []\n", &[], ".a = .a + [\"z\"]", "a:\n  - z\n"),
    ("a: []\n", &[], ".a = .a * [\"z\"]", "a:\n  - z\n"),
    ("a: []\n", &[], ".a = .a *+ [\"z\"]", "a:\n  - z\n"),
    ("a: []\n", &[], ".a = (.a + [\"z\"]) + [\"w\"]", "a:\n  - z\n  - w\n"),
    ("a: []\n", &[], ".a = (.a + \"z\") + \"w\"", "a:\n  - z\n  - w\n"),
    ("a: []\n", &[], ".a += [\"z\"]", "a:\n  - z\n"),
    ("a: []\n", &[], ".a += \"z\"", "a:\n  - z\n"),
    ("a: []\n", &[], ".c = .a + [\"z\"]", "a: []\nc:\n  - z\n"),
    ("a: []\n", &[], ".c = .a + \"z\"", "a: []\nc:\n  - z\n"),
    ("a: []\nc: [1]\n", &[], ".c = .a + [\"z\"]", "a: []\nc: [z]\n"),
    ("a: []\nc: [1]\n", &[], ".c = .a + \"z\"", "a: []\nc: [z]\n"),
    ("a: [] # ac\n", &[], ".a + [\"z\"]", "- z\n"),
    ("a: [] # ac\nb: 1\n", &[], ".a = .a + \"z\"", "a:\n  - z\nb: 1 # ac\n"),
    ("a: [] # ac\nb: 1\n", &[], ".a = .a + [\"z\"]", "a:\n  - z\nb: 1 # ac\n"),
    ("a: &anc []\n", &[], ".a + \"z\"", "&anc\n- z\n"),
    ("a: &anc []\n", &[], ".a + [\"z\"]", "&anc\n- z\n"),
    ("a: []\nb: 'q'\n", &[], ".a + .b", "- 'q'\n"),
    ("a: []\nb: ['x']\n", &[], ".a + .b", "- 'x'\n"),
    ("a: []\nb: ['x']\n", &[], ".a = .a + .b", "a:\n  - 'x'\nb: ['x']\n"),
    ("a: []\nb: ['x']\n", &[], ".a = .b + .a", "a: ['x']\nb: ['x']\n"),
    ("a: []\nb: ['x']\n", &[], ".a = .a * .b", "a: ['x']\nb: ['x']\n"),
    ("[]\n", &[], ". + [\"z\"]", "- z\n"),
    ("[]\n", &[], ". = . + \"z\"", "- z\n"),
    ("[]\n", &[], ". = . + [\"z\"]", "- z\n"),
    ("a: {}\n", &[], ".a + {\"k\": 1}", "k: 1\n"),
    ("a: {}\n", &[], ".a * {\"k\": 1}", "k: 1\n"),
    ("a: {}\n", &[], ".a + {}", "{}\n"),
    ("a: {}\n", &[], ".a * null", "{}\n"),
    ("a: {}\n", &[], ".a = .a + {\"k\": 1}", "a:\n  k: 1\n"),
    ("a: {}\n", &[], ".a = .a * {\"k\": 1}", "a:\n  k: 1\n"),
    ("a: {}\n", &[], ".c = .a + {\"k\": 1}", "a: {}\nc:\n  k: 1\n"),
    ("a: {}\nc: {z: 1}\n", &[], ".c = .a + {\"k\": 1}", "a: {}\nc: {k: 1}\n"),
    ("a: {}\nb: {k: 1}\n", &[], ".a + .b", "k: 1\n"),
    ("a: {}\nb: {k: 1}\n", &[], ".a * .b", "k: 1\n"),
    ("a: {}\nb: {k: 1}\n", &[], ".a = .a * .b", "a:\n  k: 1\nb: {k: 1}\n"),
    ("a: {}\nb: {k: 1}\n", &[], ".b + .a", "{k: 1}\n"),
    // 3. `[.m + .z]` and absent-key `+` in constructions
    ("m: {x: 1, y: [2]}\n", &[], "[.m + .z]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "[.z + .m]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "[.m + .z.w]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "[.m + .z[0]]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\nn: null\n", &[], "[.m + .n.z]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "[(.m + .z) + .w]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "[.m + (.z + .w)]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "[.z + .w]", "[]\n"),
    ("m: {x: 1, y: [2]}\n", &[], "{\"k\": (.z + .w)}", ""),
    ("m: {x: 1, y: [2]}\n", &[], "[.m * .z]", "[]\n"),
    ("m: {x: 1, y: [2]}\n", &[], "[.m * null]", "- {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "{\"k\": (.m + .z)}", "k: {x: 1, y: [2]}\n"),
    ("m: {x: 1, y: [2]}\n", &[], "{\"k\": 1, \"v\": (.m + .z)}", "k: 1\nv:\n  x: 1\n  y: [2]\n"),
    ("m: {x: 1, y: [2]}\na: ['dog']\n", &[], "[.m + .z, .a + .z]", "- {x: 1, y: [2]}\n- ['dog']\n"),
    ("m:\n  x: 1 # c\n", &[], "[.m + .z]", "- x: 1 # c\n"),
    ("m: {x: 1} # mc\n", &[], "[.m + .z]", "- {x: 1} # mc\n"),
    ("i: 1 # ic\nb: true # bc\n", &[], "[.i + .z, .b + .z]", "- 1 # ic\n- true # bc\n"),
];

#[test]
fn assign_merges_empty_flow_and_absent_key_constructions_7070() -> Result<()> {
    for &(document, flags, filter, want) in ROWS {
        let (out, code) = run_yq_stdin(filter, document, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{document:?} | {filter} {flags:?}"
        );
    }
    Ok(())
}

/// A chained self-append (`.a = (.a + "z") + "w"`) must not strip anchors declared on existing
/// elements of `.a` or force alias `*x` to expand. (Unlike single `.a = .a + "z"`, chained
/// self-append leaves `z` and `w` plain because `WriteTarget::appends` tracks one append per write.)
#[test]
fn chained_self_append_keeps_element_anchors_and_aliases_7070() -> Result<()> {
    let doc = "a: [&x 'dog']\nb: *x\n";
    let (out, code) = run_yq_stdin(".a = (.a + \"z\") + \"w\"", doc, &[])?;
    assert_eq!((out.as_str(), code), ("a: [&x 'dog', z, w]\nb: *x\n", 0));
    Ok(())
}

/// `.m + null` and `[.m + .n]` (where `n: null` is present) fail on a mapping in both yq v4.53.3
/// and succinctly; yq names the operand paths (`(m)`, `(n)`), whereas succinctly prints `()` for
/// all container arithmetic errors (recorded under #6904 in `docs/compliance/yq/limitations.md`).
#[test]
fn mapping_plus_real_null_refuses_7070() -> Result<()> {
    let doc = "m: {x: 1, y: [2]}\nn: null\n";
    for filter in [".m + null", "[.m + null]", "[.m + .n]", ".c = .m + null"] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.trim(), code),
            ("", "Error: !!null () cannot be added to a !!map ()", 1),
            "{filter}"
        );
    }
    Ok(())
}
