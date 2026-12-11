//! #8775: the check a slice makes before it writes walks an alias's target once, not at every
//! alias, so a doubling chain of aliases costs a walk per line instead of 2^lines.

use crate::run_yq_stdin;

/// `l`, whose first item anchors `a0` and each later item `aN` as two aliases of `a(N-1)`.
fn chain(n: usize) -> String {
    let mut doc = String::from("l:\n  - {a0: &a0 [x, y]}\n");
    for i in 1..=n {
        let p = i - 1;
        doc.push_str(&format!("  - {{a{i}: &a{i} [*a{p}, *a{p}]}}\n"));
    }
    doc
}

#[test]
fn a_slice_of_a_doubling_alias_chain_finishes_8775() -> anyhow::Result<()> {
    // 2^60 walks would never finish.
    let (out, code) = run_yq_stdin(".l[1:]", &chain(60), &[])?;
    assert_eq!(code, 0);
    assert_eq!(out.lines().count(), 60);
    assert!(
        out.starts_with("- {a1: &a1 [[x, y], [x, y]]}\n- {a2: &a2 [*a1, *a1]}\n"),
        "{out}"
    );
    Ok(())
}

#[test]
fn a_failure_behind_an_alias_is_still_found_before_the_slice_is_written_8775() -> anyhow::Result<()>
{
    // The scalar that does not decode is reached through the aliases only.
    for input in [
        "- &a \"x\\q\"\n- k: *a\n- j: *a\n",
        "- &a [\"x\\q\"]\n- [ok, *a, *a]\n",
    ] {
        let (out, code) = run_yq_stdin(".[1:]", input, &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{input:?}");
    }
    // An array of nodes is checked the same way.
    let (out, code) = run_yq_stdin("[.[1], .[2]]", "- &a \"x\\q\"\n- k: *a\n- j: *a\n", &[])?;
    assert_eq!((out.as_str(), code), ("", 1));
    Ok(())
}

#[test]
fn an_element_that_is_an_alias_already_checked_is_not_walked_again_8775() -> anyhow::Result<()> {
    let input = "- &a [1, 2]\n- *a\n- *a\n- x\n";
    for (filter, expected) in [
        (".[1:]", "- [1, 2]\n- [1, 2]\n- x\n"),
        ("[.[1], .[2]]", "- - 1\n  - 2\n- - 1\n  - 2\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
