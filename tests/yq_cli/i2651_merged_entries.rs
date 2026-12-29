//! #2651: a mapping added to a mapping with `+=` keeps what its nodes carry (yq v4.53.3).

use crate::run_yq_stdin;
use anyhow::Result;

const HEAD: &str = "d: \"s\" # dc\nf: {x: \"p\"} # fc\n";
const G: &str = "g:\n  # kh\n  k: 'q' # kc\n  m: # mc\n    z: 1 # zc\n  w: {a: 1} # wc\n";

/// Runs each filter on `doc` and compares the output, which has to read back.
fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
        assert_eq!(run_yq_stdin(".", &out, &["-o=json"])?.1, 0, "{filter}");
    }
    Ok(())
}

#[test]
fn a_new_entry_of_a_mapping_keeps_its_node_2651() -> Result<()> {
    let doc = format!("{HEAD}{G}");
    for (filter, added) in [
        (".g += {\"n\": .d}", "  n: \"s\" # dc\n"),
        (".d as $x | .g += {\"n\": $x}", "  n: \"s\" # dc\n"),
        (".g = .g + {\"n\": .d}", "  n: \"s\" # dc\n"),
        (
            ".g += {\"n\": .f, \"o\": .f}",
            "  n: {x: \"p\"} # fc\n  o:\n    x: \"p\"\n",
        ),
        (
            ".g += {\"n\": {\"z\": .d}, \"o\": [.d]}",
            "  n:\n    z: \"s\" # dc\n  o:\n    - \"s\" # dc\n",
        ),
        (
            ".g += {\"n\": .d, \"x\": \"lit\"}",
            "  n: \"s\" # dc\n  x: lit\n",
        ),
        (".g += {\"k\": .g.k, \"n\": .d}", "  n: \"s\" # dc\n"),
        (". += {\"n\": .d}", "n: \"s\" # dc\n"),
    ] {
        check(&doc, &[(filter, &format!("{doc}{added}"))])?;
    }
    check(
        &doc,
        &[(
            ".g += {\"n\": .d} | .d = \"x\"",
            &format!("d: \"x\" # dc\nf: {{x: \"p\"}} # fc\n{G}  n: \"s\" # dc\n"),
        )],
    )
}

/// yq replaces the value of a key that is there and keeps the key with the comment above it.
#[test]
fn a_replaced_entry_of_a_mapping_takes_its_node_2651() -> Result<()> {
    let doc = format!("{HEAD}{G}");
    let replaced = "g:\n  # kh\n  k: \"s\" # dc\n  m: # mc\n    z: 1 # zc\n  w: {a: 1} # wc\n";
    for (filter, g) in [
        (".g += {\"k\": .d}", replaced),
        (".g = .g + {\"k\": .d}", replaced),
        (
            ".g += {\"m\": .d}",
            "g:\n  # kh\n  k: 'q' # kc\n  m: \"s\" # dc\n  w: {a: 1} # wc\n",
        ),
        (
            ".g += {\"w\": .g.m}",
            "g:\n  # kh\n  k: 'q' # kc\n  m: # mc\n    z: 1 # zc\n  w:\n    z: 1 # zc\n",
        ),
        (
            ".g += {\"m\": {\"z\": .d}}",
            "g:\n  # kh\n  k: 'q' # kc\n  m: # mc\n    z: \"s\" # dc\n  w: {a: 1} # wc\n",
        ),
        (
            ".g += {\"k\": .g.w, \"w\": .g.k}",
            "g:\n  # kh\n  k: {a: 1} # wc\n  m: # mc\n    z: 1 # zc\n  w: 'q' # kc\n",
        ),
    ] {
        check(&doc, &[(filter, &format!("{HEAD}{g}"))])?;
    }
    Ok(())
}

#[test]
fn an_alias_added_to_a_mapping_keeps_its_comment_2651() -> Result<()> {
    let doc = "a: &x [1, 2]\nb: *x # bc\ng:\n  k: 1 # kc\n";
    check(
        doc,
        &[
            (".g += {\"n\": .b}", &format!("{doc}  n: *x # bc\n")),
            (
                ".g += {\"k\": .b}",
                "a: &x [1, 2]\nb: *x # bc\ng:\n  k: *x # bc\n",
            ),
            // yq declares `&x` a second time.
            (".g += {\"n\": .a}", &format!("{doc}  n: [1, 2]\n")),
        ],
    )
}

#[test]
fn an_entry_added_to_an_item_or_a_flow_mapping_2651() -> Result<()> {
    check(
        "d: \"s\" # dc\ns:\n  - a: 1 # ac\n  - n: 2 # nc\n",
        &[
            (
                ".s[] += {\"n\": .d}",
                "d: \"s\" # dc\ns:\n  - a: 1 # ac\n    n: \"s\" # dc\n  - n: \"s\" # dc\n",
            ),
            (
                ".s[1] += {\"n\": .d}",
                "d: \"s\" # dc\ns:\n  - a: 1 # ac\n  - n: \"s\" # dc\n",
            ),
        ],
    )?;
    // yq writes the comment too, which breaks the line inside the braces.
    check(
        "d: \"s\" # dc\nw: {o: 1} # wc\n",
        &[(
            ".w += {\"n\": .d}",
            "d: \"s\" # dc\nw: {o: 1, n: \"s\"} # wc\n",
        )],
    )
}

/// The other entry of the same key text keeps its comment and style (#8161). The added one prints
/// plain, where yq prints it as `"s" # dc`.
#[test]
fn an_entry_beside_one_of_the_same_text_leaves_it_alone_2651() -> Result<()> {
    check(
        "d: \"s\" # dc\nm:\n  1: a # c\n",
        &[(
            ".m += {\"1\": .d}",
            "d: \"s\" # dc\nm:\n  1: a # c\n  \"1\": s\n",
        )],
    )?;
    check(
        "d: \"s\" # dc\nm:\n  a: 1\n  a: {x: 1} # c\n",
        &[(
            ".m += {\"a\": .d}",
            "d: \"s\" # dc\nm:\n  a: s\n  a: {x: 1} # c\n",
        )],
    )
}
