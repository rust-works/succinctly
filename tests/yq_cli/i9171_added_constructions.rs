//! #9171: a construction added to a sequence with `+=` (`.b += [{"n": .u[0].name}]`,
//! `.b += [.u[] | .age += 1]`), or assigned as a list of nodes before another stage, takes the
//! comments, quoting and style of the nodes it is made of. Every expected value is captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const NODES: &str =
    "u:\n  - name: \"x\" # n1\n    age: 1 # a1\n  # h2\n  - {name: 'y', age: 2} # n2\n";

/// What follows [`NODES`]: the sequence the rows add to.
const HELD: &str = "b:\n  - p # o0\n  - 'q' # o1\n";

#[test]
fn a_construction_added_to_a_sequence_keeps_its_nodes_presentation_9171() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (".b += [.u[] | .age += 1]", "  - name: \"x\" # n1\n    age: 2 # a1\n  # h2\n  - {name: 'y', age: 3} # n2\nz: 1 # z1\n"),
        (".b += [.u[] | del(.age)]", "  - name: \"x\" # n1\n  # h2\n  - {name: 'y'} # n2\nz: 1 # z1\n"),
        (".b += (.u | map(del(.age)))", "  - name: \"x\" # n1\n  # h2\n  - {name: 'y'} # n2\nz: 1 # z1\n"),
        (r#".b += [.u[] | select(.age > 1) | .name |= "k"]"#, "  # h2\n  - {name: 'k', age: 2} # n2\nz: 1 # z1\n"),
        (r#".b += [.u[] | {"n": .name}]"#, "  - n: \"x\" # n1\n  - n: 'y'\nz: 1 # z1\n"),
        (r#".b += (.u | map({"n": .name}))"#, "  - n: \"x\" # n1\n  - n: 'y'\nz: 1 # z1\n"),
        (".b += [.u[] | [.age, .name]]", "  - - 1 # a1\n    - \"x\" # n1\n  - - 2\n    - 'y'\nz: 1 # z1\n"),
        (".b += [.u[].age + 1]", "  - 2 # a1\n  - 3\nz: 1 # z1\n"),
        (r#".b += [(.u[0] | .age = 5), {"k": .u[1].name}, 7]"#, "  - name: \"x\" # n1\n    age: 5 # a1\n  - k: 'y'\n  - 7\nz: 1 # z1\n"),
        (r#".b += [{"n": .u[0].name}, 3, .u[1]]"#, "  - n: \"x\" # n1\n  - 3\n  # h2\n  - {name: 'y', age: 2} # n2\nz: 1 # z1\n"),
        (r#".b = .b + [{"n": .u[0].name}]"#, "  - n: \"x\" # n1\nz: 1 # z1\n"),
        (".b += [.u[0] | .age = 5] | .y = 2", "  - name: \"x\" # n1\n    age: 5 # a1\nz: 1 # z1\ny: 2\n"),
        (".b += [.u[0].name, .u[1]] | .y = 2", "  - \"x\" # n1\n  # h2\n  - {name: 'y', age: 2} # n2\nz: 1 # z1\ny: 2\n"),
        (r#".y = 2 | .b += [{"n": .u[0].name}]"#, "  - n: \"x\" # n1\nz: 1 # z1\ny: 2\n"),
    ];
    let doc = format!("{NODES}{HELD}z: 1 # z1\n");
    for (filter, want) in rows {
        let (got, code) = run_yq_stdin(filter, &doc, &[])?;
        // The source itself is not compared: #9171 is about the copy.
        let added = got.split_once(HELD).map(|(_, added)| added);
        assert_eq!((added, code), (Some(want), 0), "{filter}: {got}");
    }
    Ok(())
}

#[test]
fn constructions_at_other_places_9171() -> Result<()> {
    const MIXED: &str = "b:\n  - x: 5 # c0\n  - x: 2 # c1\nf: [1, 'p']\nm: {k: 'v'} # mc\ng:\n  a: 1 # g1\ns: \"k\" # sc\nn: null\n";
    const ROOT: &str = "- p # c0\n- k: \"v\" # c1\n";
    const ALIAS: &str = "a: &x \"s\" # sc\nb: *x\nl:\n  - 1\n  - 2 # l1\nq: \"t\" # tc\n";
    const EMPTY: &str = "e: [] # ec\nq: \"t\"\ns: \"u\" # sc\n";
    #[rustfmt::skip]
    let rows = [
        (MIXED, ".b += [.b[] | .x += 1]", "b:\n  - x: 5 # c0\n  - x: 2 # c1\n  - x: 6 # c0\n  - x: 3 # c1\nf: [1, 'p']\nm: {k: 'v'} # mc\ng:\n  a: 1 # g1\ns: \"k\" # sc\nn: null\n"),
        (MIXED, r#".b += [{"k": .b[0].x}]"#, "b:\n  - x: 5 # c0\n  - x: 2 # c1\n  - k: 5 # c0\nf: [1, 'p']\nm: {k: 'v'} # mc\ng:\n  a: 1 # g1\ns: \"k\" # sc\nn: null\n"),
        (MIXED, r#".f += [.m.k, {"k": .m.k}]"#, "b:\n  - x: 5 # c0\n  - x: 2 # c1\nf: [1, 'p', 'v', {k: 'v'}]\nm: {k: 'v'} # mc\ng:\n  a: 1 # g1\ns: \"k\" # sc\nn: null\n"),
        (MIXED, r#".g += {"o": (.m | .k = "w")}"#, "b:\n  - x: 5 # c0\n  - x: 2 # c1\nf: [1, 'p']\nm: {k: 'w'} # mc\ng:\n  a: 1 # g1\n  o: {k: 'w'} # mc\ns: \"k\" # sc\nn: null\n"),
        (MIXED, r#"(.b, .n) += [{"k": .s}]"#, "b:\n  - x: 5 # c0\n  - x: 2 # c1\n  - k: \"k\" # sc\nf: [1, 'p']\nm: {k: 'v'} # mc\ng:\n  a: 1 # g1\ns: \"k\" # sc\nn:\n  - k: \"k\" # sc\n"),
        (ROOT, r#". += [{"n": .[1].k}]"#, "- p # c0\n- k: \"v\" # c1\n- n: \"v\" # c1\n"),
        (ROOT, r#". += [{"n": .[1].k}, .[0]]"#, "- p # c0\n- k: \"v\" # c1\n- n: \"v\" # c1\n- p # c0\n"),
        (EMPTY, r#".e += [{"n": .s}, .q]"#, "e:\n  - n: \"u\" # sc\n  - \"t\"\nq: \"t\" # ec\ns: \"u\" # sc\n"),
        (ALIAS, r#".l += [{"k": .b, "z": .q}]"#, "a: &x \"s\" # sc\nb: *x\nl:\n  - 1\n  - 2 # l1\n  - k: *x\n    z: \"t\" # tc\nq: \"t\" # tc\n"),
        (ALIAS, ".l = [.b, .q] | .y = 1", "a: &x \"s\" # sc\nb: *x\nl:\n  - *x\n  - \"t\" # tc\nq: \"t\" # tc\ny: 1\n"),
        (ALIAS, r#".l += [.q, {"k": .q}] | .a = "u""#, "a: &x \"u\" # sc\nb: *x\nl:\n  - 1\n  - 2 # l1\n  - \"t\" # tc\n  - k: \"t\" # tc\nq: \"t\" # tc\n"),
    ];
    for (doc, filter, want) in rows {
        assert_eq!(
            run_yq_stdin(filter, doc, &[])?,
            (want.to_string(), 0),
            "{filter} on {doc:?}"
        );
    }
    Ok(())
}

/// [`HELD`] had comments of its own on the items the list replaces.
#[test]
fn a_list_of_nodes_before_another_stage_keeps_their_presentation_9171() -> Result<()> {
    #[rustfmt::skip]
    let rows = [
        (".b = [.u[]] | .y = 2", "  - name: \"x\" # n1\n    age: 1 # a1\n  # h2\n  - {name: 'y', age: 2} # n2\nz: 1 # z1\ny: 2\n"),
        (".b = [.u[].name, 5, .z] | .z = 2", "  - \"x\" # n1\n  - 'y'\n  - 5\n  - 1 # z1\nz: 2 # z1\n"),
        (".b = [.b[1], .z] | .y = 2", "  - 'q' # o1\n  - 1 # z1\nz: 1 # z1\ny: 2\n"),
        (".b = [.u[].name] | .u = 0", "  - \"x\" # n1\n  - 'y'\nz: 1 # z1\n"),
    ];
    let doc = format!("{NODES}{HELD}z: 1 # z1\n");
    for (filter, want) in rows {
        let (got, code) = run_yq_stdin(filter, &doc, &[])?;
        let listed = got.split_once("\nb:\n").map(|(_, listed)| listed);
        assert_eq!((listed, code), (Some(want), 0), "{filter}: {got}");
    }
    Ok(())
}
