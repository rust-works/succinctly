//! #8782: a nested alias whose anchor the output does not hold is written in its target's flow
//! style by the cursor read and by the DOM routes alike (#2651 made the DOM routes agree). yq
//! v4.53.3 prints `*a`, which cannot be read back without `&a` (rule 4(a) in
//! `docs/compliance/yq/limitations.md`); its `explode(.)` writes `{x: 1}` in each place.

use anyhow::Result;

use crate::run_yq_stdin;

#[test]
fn a_nested_dropped_alias_is_flow_style_on_every_route_8782() -> Result<()> {
    let seq = "a: &a {x: 1} # ac\nb:\n  - *a\n  - *a\n";
    let map = "a: &a {x: 1} # ac\nb:\n  k: *a\n";
    let items = "- {x: 1}\n- {x: 1}\n";
    let rows: &[(&str, &str, &str)] = &[
        (seq, ".b", items),
        (seq, "1 as $i | .b", items),
        (seq, "del(.a)", "b:\n  - {x: 1}\n  - {x: 1}\n"),
        (seq, "{\"q\": .b}", "q:\n  - {x: 1}\n  - {x: 1}\n"),
        (map, ".b", "k: {x: 1}\n"),
        (map, "1 as $i | .b", "k: {x: 1}\n"),
        (map, "del(.a)", "b:\n  k: {x: 1}\n"),
    ];
    for (input, filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, input, &[])?;
        assert_eq!((out.as_str(), code), (*want, 0), "{filter}");
    }
    Ok(())
}
