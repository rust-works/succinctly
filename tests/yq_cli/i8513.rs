//! #8513: a slice alone and an array of nodes check each element before writing it, and that check
//! stopped at the evaluator's 256 levels where the writers (and yq) print any depth.

use anyhow::Result;

use crate::run_yq_stdin;

/// A mapping of `depth` nested `k` keys, written as a block whose first key sits at `indent`.
fn nested(depth: usize, indent: usize) -> String {
    (1..depth)
        .map(|level| {
            let value = if level == depth - 1 { " 1" } else { "" };
            format!("{}k:{value}\n", " ".repeat(indent + 2 * (level - 1)))
        })
        .collect()
}

#[test]
fn a_deep_element_of_a_slice_or_an_array_of_nodes_is_printed() -> Result<()> {
    for depth in [300, 1000] {
        let input = format!("a:\n  - 0\n  - k:\n{}", nested(depth, 6));
        let item = format!("- k:\n{}", nested(depth, 4));
        for (filter, expected) in [(".a[1:]", item.clone()), ("[.a[]]", format!("- 0\n{item}"))] {
            let (out, code) = run_yq_stdin(filter, &input, &[])?;
            assert_eq!(code, 0, "{filter} at {depth}");
            assert_eq!(out, expected, "{filter} at {depth}");
        }
    }
    Ok(())
}

/// A chain of `depth` aliases, each a sequence holding the one before: the writers expand it, at
/// more stack per level than the check spends, so the check has to give up well before they would.
#[test]
fn an_alias_chain_too_deep_to_write_is_refused_not_overflowed() -> Result<()> {
    let depth = 200_000;
    let input: String = core::iter::once("- &a0 1\n".to_string())
        .chain((1..depth).map(|i| format!("- &a{i} [*a{}]\n", i - 1)))
        .collect();
    for (filter, args) in [(".[-1:]", &[][..]), ("[.[-1]]", &["-o=json", "-I=0"][..])] {
        let (out, code) = run_yq_stdin(filter, &input, args)?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn a_deep_element_that_does_not_decode_is_still_refused_before_any_output() -> Result<()> {
    let input = format!("a:\n  - 0\n  - k:\n{}", nested(300, 6)).replace("k: 1\n", "k: \"x\\q\"\n");
    for filter in [".a[1:]", "[.a[]]"] {
        let (out, code) = run_yq_stdin(filter, &input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}
