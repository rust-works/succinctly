//! #10100: `yq ea` over one document with an alias or a merge key writes the node an alias shares
//! when the right side reads the document, in every output format: `.a.v = .n` left `b: *x` with
//! its old value outside YAML output. Expectations are captured from `yq` v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

const MAP: &str = "a: &x {v: 1}\nb: *x\nn: 7\n";
const SEQ: &str = "a: &x [1, 2]\nb: {c: *x}\nn: 7\n";
const MERGE: &str = "a: &x {v: 1, w: 2}\nb:\n  <<: *x\n  w: 3\nn: 7\n";
const SCALAR: &str = "a: &x 1\nb: *x\nn: 7\n";

/// A document, the flags after `ea`, the filter and what yq prints.
type Row = (
    &'static str,
    &'static [&'static str],
    &'static str,
    &'static str,
);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (MAP, &["-o=json", "-I=0"], ".a.v = .n", "{\"a\":{\"v\":7},\"b\":{\"v\":7},\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".b.v = .n", "{\"a\":{\"v\":7},\"b\":{\"v\":7},\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".a.v += .n", "{\"a\":{\"v\":8},\"b\":{\"v\":8},\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".b.zz = .n", "{\"a\":{\"v\":1,\"zz\":7},\"b\":{\"v\":1,\"zz\":7},\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".a = .n", "{\"a\":7,\"b\":7,\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".b = .n", "{\"a\":{\"v\":1},\"b\":7,\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".a.v = .n | .b", "{\"v\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".a.v = .n | del(.b.v)", "{\"a\":{},\"b\":{},\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".b.v = .n | explode(.)", "{\"a\":{\"v\":7},\"b\":{\"v\":7},\"n\":7}\n"),
    (MAP, &["-o=json", "-I=0"], ".n = .b | .n.v = 3", "{\"a\":{\"v\":3},\"b\":{\"v\":3},\"n\":{\"v\":3}}\n"),
    (MAP, &["-o=json", "-I=0"], ".a.v = .b.v + 1", "{\"a\":{\"v\":2},\"b\":{\"v\":2},\"n\":7}\n"),
    (SEQ, &["-o=json", "-I=0"], ".a[0] = .n", "{\"a\":[7,2],\"b\":{\"c\":[7,2]},\"n\":7}\n"),
    (SEQ, &["-o=json", "-I=0"], ".b.c[1] = .n", "{\"a\":[1,7],\"b\":{\"c\":[1,7]},\"n\":7}\n"),
    (SEQ, &["-o=json", "-I=0"], ".a += [.n]", "{\"a\":[1,2,7],\"b\":{\"c\":[1,2,7]},\"n\":7}\n"),
    (MERGE, &["-o=json", "-I=0"], ".a.v = .n", "{\"a\":{\"v\":7,\"w\":2},\"b\":{\"v\":7,\"w\":3},\"n\":7}\n"),
    (MERGE, &["-o=json", "-I=0"], ".b.v = .n", "{\"a\":{\"v\":7,\"w\":2},\"b\":{\"v\":7,\"w\":3},\"n\":7}\n"),
    (SCALAR, &["-o=json", "-I=0"], ".a = .n", "{\"a\":7,\"b\":7,\"n\":7}\n"),
    (SCALAR, &["-o=json", "-I=0"], ".b = .n", "{\"a\":1,\"b\":7,\"n\":7}\n"),
    (MAP, &["-o=props"], ".a.v = .n", "a.v = 7\nb.v = 7\nn = 7\n"),
    (MAP, &["-o=xml"], ".a.v = .n", "<a>\n  <v>7</v>\n</a>\n<b>\n  <v>7</v>\n</b>\n<n>7</n>\n"),
    (MAP, &["-o=shell"], ".a.v = .n", "a_v=7\nb_v=7\nn=7\n"),
    (MAP, &["-o=lua"], ".a.v = .n", "return {\n\t[\"a\"] = {\n\t\t[\"v\"] = 7;\n\t};\n\t[\"b\"] = {\n\t\t[\"v\"] = 7;\n\t};\n\t[\"n\"] = 7;\n};\n"),
    (MAP, &["-o=ini"], ".a.v = .n", "n = 7\n\n[a]\nv = 7\n\n[b]\nv = 7\n"),
    (MAP, &[], ".a.v = .n", "a: &x {v: 7}\nb: *x\nn: 7\n"),
    (MAP, &["-P"], ".a.v = .n", "a: &x\n  v: 7\nb: *x\nn: 7\n"),
];

fn yaml_file(content: &str) -> Result<NamedTempFile> {
    let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
    file.write_all(content.as_bytes())?;
    Ok(file)
}

#[test]
fn ea_writes_the_shared_node_from_a_computed_right_side_10100() -> Result<()> {
    for (doc, extra, filter, want) in ROWS {
        let file = yaml_file(doc)?;
        let mut flags = vec!["ea"];
        flags.extend_from_slice(extra);
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &flags)?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "`ea {extra:?} {filter}` over {doc:?}: {stderr}"
        );
    }
    Ok(())
}

/// A file that holds no document leaves the list with one.
#[test]
fn ea_counts_documents_not_files_10100() -> Result<()> {
    let (file, empty) = (yaml_file(MAP)?, yaml_file("")?);
    let (stdout, stderr, code) = run_yq_files(
        ".a.v = .n",
        &[file.path(), empty.path()],
        &["ea", "-o=json", "-I=0"],
    )?;
    assert_eq!(
        (stdout.as_str(), code),
        ("{\"a\":{\"v\":7},\"b\":{\"v\":7},\"n\":7}\n", 0),
        "{stderr}"
    );
    Ok(())
}

#[test]
fn ea_in_place_writes_the_shared_node_10100() -> Result<()> {
    let file = yaml_file(MAP)?;
    let (stdout, stderr, code) = run_yq_files(
        ".a.v = .n",
        &[file.path()],
        &["ea", "-i", "-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), code), ("", 0), "{stderr}");
    assert_eq!(
        std::fs::read_to_string(file.path())?,
        "{\"a\":{\"v\":7},\"b\":{\"v\":7},\"n\":7}\n"
    );
    Ok(())
}
