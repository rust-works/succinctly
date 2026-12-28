//! #5521: every yq encoder but YAML's reads a mapping as `-o=json` does: a `<<` source written in
//! place (`<<: {q: 1}`) and a `<<` that names nothing to merge (`<<: 5`) are left out, their comments
//! with them. Every row was captured from yq v4.53.3 (`--eval-all` from `yq ea`).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const INL: &str = "item:\n  <<: {q: 1}\n  k: 0\n";
const PRE: &str = "item:\n  q: 2\n  <<: {q: 1}\n  k: 0\n";
const LIST: &str = "a: &a {x: 1, z: 9}\nitem:\n  <<: [*a, {q: 1}]\n  k: 0\n";
const LREV: &str = "a: &a {q: 9}\nitem:\n  <<: [{q: 1}, *a]\n  k: 0\n";
const NONE: &str = "item: {<<: 5, k: 0}\n";
const ONLY: &str = "item: {<<: {q: 1}}\n";
const NEST: &str = "a: &a {<<: {z: 1}, x: 1}\nb: 2\n";
const SEQ: &str = "item:\n  - {<<: {q: 1}, k: 0}\n  - {q: 3, k: 4}\n";
const COM: &str =
    "item:\n  j: 5 # lj\n  <<:\n    # hq\n    q: 1 # lq\n  # hk\n  k: 0 # lk\nz: 3 # lz\n";

/// (document, filter, arguments, expected stdout).
#[rustfmt::skip]
const ROWS: &[(&str, &str, &[&str], &str)] = &[
    (INL, ".", &["-o=props"], "item.k = 0\n"),
    (INL, ".item.k = 1", &["-o=props"], "item.k = 1\n"),
    (ONLY, ".", &["-o=props"], ""),
    (COM, ".", &["-o=props"], "# lj\nitem.j = 5\n\n# hk lk\nitem.k = 0\n\n# lz\nz = 3\n"),
    (COM, ".item.k = 1", &["-o=props"], "# lj\nitem.j = 5\n\n# hk lk\nitem.k = 1\n\n# lz\nz = 3\n"),
    (INL, ".", &["-o=shell"], "item_k=0\n"),
    (INL, ".item.k = 1", &["-o=shell"], "item_k=1\n"),
    (ONLY, ".", &["-o=shell"], ""),
    (INL, ".", &["-o=ini"], "[item]\nk = 0\n"),
    (INL, ".item.k = 1", &["-o=ini"], "[item]\nk = 1\n"),
    (ONLY, ".", &["-o=ini"], "[item]\n"),
    (INL, ".", &["-o=lua"], "return {\n\t[\"item\"] = {\n\t\t[\"k\"] = 0;\n\t};\n};\n"),
    (INL, ".item.k = 1", &["-o=lua"], "return {\n\t[\"item\"] = {\n\t\t[\"k\"] = 1;\n\t};\n};\n"),
    (ONLY, ".", &["-o=lua"], "return {\n\t[\"item\"] = {};\n};\n"),
    (COM, ".", &["-o=lua"], "return {\n\t[\"item\"] = {\n\t\t[\"j\"] = 5; -- lj\n\t\t[\"k\"] = 0; -- lk\n\t};\n\t[\"z\"] = 3; -- lz\n};\n"),
    (COM, ".item.k = 1", &["-o=lua"], "return {\n\t[\"item\"] = {\n\t\t[\"j\"] = 5; -- lj\n\t\t[\"k\"] = 1; -- lk\n\t};\n\t[\"z\"] = 3; -- lz\n};\n"),
    (INL, ".", &["-o=xml"], "<item>\n  <k>0</k>\n</item>\n"),
    (INL, ".item.k = 1", &["-o=xml"], "<item>\n  <k>1</k>\n</item>\n"),
    (ONLY, ".", &["-o=xml"], "<item></item>\n"),
    (COM, ".", &["-o=xml"], "<item>\n  <j>5<!-- lj --></j><!-- hk -->\n  <k>0<!-- lk --></k>\n</item>\n<z>3<!-- lz --></z>\n"),
    (COM, ".item.k = 1", &["-o=xml"], "<item>\n  <j>5<!-- lj --></j><!-- hk -->\n  <k>1<!-- lk --></k>\n</item>\n<z>3<!-- lz --></z>\n"),
    (INL, ".", &["-o=toml"], "[item]\nk = 0\n"),
    (INL, ".item.k = 1", &["-o=toml"], "[item]\nk = 1\n"),
    (ONLY, ".", &["-o=toml"], "[item]\n"),
    (COM, ".", &["-o=toml"], "z = 3  # lz\n\n[item]\nj = 5  # lj\nk = 0  # lk\n"),
    (COM, ".item.k = 1", &["-o=toml"], "z = 3  # lz\n\n[item]\nj = 5  # lj\nk = 1  # lk\n"),
    (INL, ".", &["-o=kyaml"], "{\n  item: {\n    k: 0,\n  },\n}\n"),
    (INL, ".item.k = 1", &["-o=kyaml"], "{\n  item: {\n    k: 1,\n  },\n}\n"),
    (ONLY, ".", &["-o=kyaml"], "{\n  item: {},\n}\n"),
    (COM, ".", &["-o=kyaml"], "{\n  item: {\n    j: 5, # lj\n    # hk\n    k: 0, # lk\n  },\n  z: 3, # lz\n}\n"),
    (COM, ".item.k = 1", &["-o=kyaml"], "{\n  item: {\n    j: 5, # lj\n    # hk\n    k: 1, # lk\n  },\n  z: 3, # lz\n}\n"),
    (INL, ".item", &["-o=props"], "k = 0\n"),
    (INL, r#"{"a": .item}"#, &["-o=props"], "a.k = 0\n"),
    (INL, r#"{"a": .item}"#, &["-o=lua"], "return {\n\t[\"a\"] = {\n\t\t[\"k\"] = 0;\n\t};\n};\n"),
    (INL, "del(.item.k)", &["-o=props"], ""),
    (INL, ".item", &["--eval-all", "-o=props"], "k = 0\n"),
    (INL, r#"{"a": .item}"#, &["--eval-all", "-o=props"], "a.k = 0\n"),
    (PRE, ".", &["-o=props"], "item.q = 2\nitem.k = 0\n"),
    (LIST, ".", &["-o=props"], "a.x = 1\na.z = 9\nitem.x = 1\nitem.z = 9\nitem.k = 0\n"),
    (LIST, ".item.k = 1", &["-o=props"], "a.x = 1\na.z = 9\nitem.x = 1\nitem.z = 9\nitem.k = 1\n"),
    (LREV, ".", &["-o=props"], "a.q = 9\nitem.q = 9\nitem.k = 0\n"),
    (LREV, r#"{"a": .item}"#, &["-o=shell"], "a_q=9\na_k=0\n"),
    (NONE, ".", &["-o=props"], "item.k = 0\n"),
    (NONE, ".", &["-o=kyaml"], "{\n  item: {\n    k: 0,\n  },\n}\n"),
    (NEST, ".", &["-o=props"], "a.x = 1\nb = 2\n"),
    (SEQ, ".item", &["-o=csv"], "k\n0\n4\n"),
    (SEQ, ".item", &["-o=tsv"], "k\n0\n4\n"),
    (SEQ, ".item | @csv", &[], "k\n0\n4\n"),
    (SEQ, ".item | @tsv", &[], "k\n0\n4\n"),
    (SEQ, ".item | to_csv", &[], "k\n0\n4\n"),
    (SEQ, ".item | to_tsv", &[], "k\n0\n4\n"),
    (SEQ, ".item", &["-o=kyaml"], "[\n  {\n    k: 0,\n  },\n  {\n    q: 3,\n    k: 4,\n  },\n]\n"),
    (INL, ".item | to_props", &[], "k = 0\n\n"),
    (INL, r#"{"a": .item} | @props"#, &[], "a.k = 0\n\n"),
    (COM, ".item | to_props", &[], "# lj\nj = 5\n\n# hk lk\nk = 0\n\n"),
    (COM, r#"{"a": .item} | to_props"#, &[], "# lj\na.j = 5\n\n# hk lk\na.k = 0\n\n"),
    (INL, ".item | to_xml", &[], "<k>0</k>\n\n"),
    (INL, r#"{"a": .item} | to_xml"#, &[], "<a>\n  <k>0</k>\n</a>\n\n"),
    (INL, "[.item] | @csv", &[], "k\n0\n"),
    (INL, ".item", &["-o=props", "--yaml-fix-merge-anchor-to-spec"], "q = 1\nk = 0\n"),
    (INL, ".item.q", &["-o=props"], "1\n"),
];

#[test]
fn encoders_leave_out_an_inline_merge_source_5521() -> Result<()> {
    for &(doc, filter, args, expected) in ROWS {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (out.as_str(), code),
            (expected, 0),
            "{filter} {args:?} over {doc:?}: {err}"
        );
    }
    Ok(())
}
