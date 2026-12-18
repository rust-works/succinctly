//! #8793: a sequence built from document nodes, and a pipe of appends, keep the presentation of
//! the nodes they copy, as yq's clones do: `.x = [.b, .b]` writes `- 'w' # bee` twice, and
//! `.a += .c | .a += .b` appends `- 'd' # cc` and `- 'w' # bee`. Every output was captured from
//! yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n";

/// A lone assignment of a construction: each item read from the document is its node's clone, from
/// the first slot, and a literal or an absent node is plain.
const BUILT: &[(&str, &str)] = &[
    (".x = [.b, .b]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - 'w' # bee\n  - 'w' # bee\n"),
    (".a = [.b, .b]", "a:\n  - 'w' # bee\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a = [.c]", "a:\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".x = [.m, .c]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - k: 'v' # mk\n  - \"d\" # cc\n"),
    (".x = [.l]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - [1, 2] # ll\n"),
    (".x = [.a[1], .m.k]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - \"y\" # why\n  - 'v' # mk\n"),
    (".m.x = [.m.k]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\n  x:\n    - 'v' # mk\nl: [1, 2] # ll\n"),
    (".x = [.b, 1]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - 'w' # bee\n  - 1\n"),
    (".x = [1, .b, \"z\", .c]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - 1\n  - 'w' # bee\n  - z\n  - \"d\" # cc\n"),
    (".x = [.b, (.c, .m.k)]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - 'w' # bee\n  - \"d\" # cc\n  - 'v' # mk\n"),
    (".x = [.b, .zz]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - 'w' # bee\n"),
    (".a = [\"z\", .c]", "a:\n  - z\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
];

/// A pipe of appends: each stage's elements come after what the sequence held before it, and one
/// appended by itself takes the style of the sequence's first item as that stage finds it.
const PIPES: &[(&str, &str)] = &[
    (".a += .c | .a += .b", "a:\n  - 'x'\n  - \"y\" # why\n  - 'd' # cc\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a += .c | .a += .c", "a:\n  - 'x'\n  - \"y\" # why\n  - 'd' # cc\n  - 'd' # cc\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a += .c | .a += .b | .a += [.m.k, .c]", "a:\n  - 'x'\n  - \"y\" # why\n  - 'd' # cc\n  - 'w' # bee\n  - 'v' # mk\n  - \"d\" # cc\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a = .a + .c | .a += .b", "a:\n  - 'x'\n  - \"y\" # why\n  - 'd' # cc\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a += .l | .a += .c", "a:\n  - 'x'\n  - \"y\" # why\n  - 1\n  - 2\n  - 'd' # cc\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a += [] | .a += .c", "a:\n  - 'x'\n  - \"y\" # why\n  - 'd' # cc\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".x = [.b] | .x += .c", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - 'w' # bee\n  - 'd' # cc\n"),
    (".a = [.b] | .a += [.c, 2]", "a:\n  - 'w' # bee\n  - \"d\" # cc\n  - 2\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a += .c | .a = [.b]", "a:\n  - 'w' # bee\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".x = [.b, .c] | .x = [.b]", "a:\n  - 'x'\n  - \"y\" # why\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\nx:\n  - 'w' # bee\n"),
    (".a = [1] | .a += .b", "a:\n  - 1\n  - w # bee\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
    (".a += .c | .a = [.b] | .a += .c", "a:\n  - 'w' # bee\n  - 'd' # cc\nb: 'w' # bee\nc: \"d\" # cc\nf: ['p', \"q\"]\nm:\n  k: 'v' # mk\nl: [1, 2] # ll\n"),
];

fn check(rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, DOC, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_8793_built_sequence_clones_its_nodes() -> Result<()> {
    check(BUILT)
}

#[test]
fn test_8793_pipe_of_appends_clones_its_nodes() -> Result<()> {
    check(PIPES)
}

/// A flow sequence takes the clones' quoting but not their comments, which yq writes inside the
/// brackets (`f: ['p', "q", 'd', # cc` / `  'w', # bee` / `]`): recorded in `limitations.md`.
#[test]
fn test_8793_flow_sequence_drops_the_copied_comments() -> Result<()> {
    let (out, code) = run_yq_stdin(".f += .c | .f += .b", DOC, &[])?;
    assert_eq!(code, 0);
    assert!(out.contains("f: ['p', \"q\", 'd', 'w']\n"), "{out}");
    Ok(())
}

/// A sequence written over an empty flow one (`n: [] # nn`) is a block sequence without that
/// comment, and so is one written over a flow mapping, as in yq.
#[test]
fn test_8793_built_sequence_over_an_empty_flow_or_a_mapping_is_block() -> Result<()> {
    for (doc, filter, want) in [
        (
            "c: \"d\" # cc\nn: [] # nn\n",
            ".n = [.c]",
            "c: \"d\" # cc\nn:\n  - \"d\" # cc\n",
        ),
        (
            "c: \"d\" # cc\nn: [] # nn\n",
            ".n = [.c, 2]",
            "c: \"d\" # cc\nn:\n  - \"d\" # cc\n  - 2\n",
        ),
        (
            "c: \"d\" # cc\ne: {k: 1} # ee\n",
            ".e = [.c]",
            "c: \"d\" # cc\ne:\n  - \"d\" # cc\n",
        ),
    ] {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}
