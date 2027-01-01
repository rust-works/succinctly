//! #10100: `yq ea` over one document with an alias or a merge key writes the node an alias shares
//! when the right side reads the document, whatever `-o` encoder prints it. The encoder is a stage
//! of the evaluated filter, and the gate that admits the write declined it for every encoder but
//! kyaml, props and Lua. Expectations are captured from `yq` v4.53.3.

use std::io::Write;

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::run_yq_files;

const MAP: &str = "a: &x {v: 1}\nb: *x\nn: 7\n";
const SEQ: &str = "a: &x [1, 2]\nb: {c: *x}\nn: 7\n";
const MERGE: &str = "a: &x {v: 1, w: 2}\nb:\n  <<: *x\n  w: 3\nn: 7\n";
const SCALAR: &str = "a: &x 1\nb: *x\nn: 7\n";
const TEXT: &str = "a: &x {v: p}\nb: *x\nn: q r\n";
const HEADED: &str = "# head\na: &x {v: 1}\nb: *x\nn: 7\n";

const MAP_XML: &str = "<a>\n  <v>7</v>\n</a>\n<b>\n  <v>7</v>\n</b>\n<n>7</n>\n";

/// A document, the output format, the filter and what yq prints.
type Row = (&'static str, &'static str, &'static str, &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (MAP, "xml", ".a.v = .n", MAP_XML),
    (MAP, "xml", ".b.v = .n", MAP_XML),
    (MAP, "xml", ".a.v += .n", "<a>\n  <v>8</v>\n</a>\n<b>\n  <v>8</v>\n</b>\n<n>7</n>\n"),
    (MAP, "xml", ".b = .n", "<a>\n  <v>1</v>\n</a>\n<b>7</b>\n<n>7</n>\n"),
    (MAP, "xml", ".a.v = .n | .b", "<v>7</v>\n"),
    (SEQ, "xml", ".a[0] = .n", "<a>7</a>\n<a>2</a>\n<b>\n  <c>7</c>\n  <c>2</c>\n</b>\n<n>7</n>\n"),
    (MERGE, "xml", ".b.v = .n", "<a>\n  <v>7</v>\n  <w>2</w>\n</a>\n<b>\n  <v>7</v>\n  <w>3</w>\n</b>\n<n>7</n>\n"),
    (HEADED, "xml", ".a.v = .n", "<!-- head -->\n<a>\n  <v>7</v>\n</a>\n<b>\n  <v>7</v>\n</b>\n<n>7</n>\n"),
    (MAP, "shell", ".a.v = .n", "a_v=7\nb_v=7\nn=7\n"),
    (MAP, "shell", ".a.v = .n | explode(.)", "a_v=7\nb_v=7\nn=7\n"),
    (MAP, "shell", ".a.v = .n | .b.v", "value=7\n"),
    (MERGE, "shell", ".a.v = .n", "a_v=7\na_w=2\nb_v=7\nb_w=3\nn=7\n"),
    // `parent` and `root` stay on the list route, which counts the created `c` as yq does.
    (MAP, "shell", ".c = (.b | parent | length)", "a_v=1\nb_v=1\nn=7\nc=4\n"),
    (MAP, "shell", ".c = (.b | root | length)", "a_v=1\nb_v=1\nn=7\nc=4\n"),
    (MAP, "props", ".c = (.b | parent | length)", "a.v = 1\nb.v = 1\nn = 7\nc = 4\n"),
    (SCALAR, "shell", ".a = .n", "a=7\nb=7\nn=7\n"),
    (SCALAR, "shell", ".b = .n", "a=1\nb=7\nn=7\n"),
    (MAP, "toml", ".a.v = .n", "n = 7\n\n[a]\nv = 7\n\n[b]\nv = 7\n"),
    (MAP, "ini", ".a.v = .n", "n = 7\n\n[a]\nv = 7\n\n[b]\nv = 7\n"),
    (MAP, "lua", ".a.v = .n", "return {\n\t[\"a\"] = {\n\t\t[\"v\"] = 7;\n\t};\n\t[\"b\"] = {\n\t\t[\"v\"] = 7;\n\t};\n\t[\"n\"] = 7;\n};\n"),
    (MAP, "kyaml", ".a.v = .n", "{\n  a: {\n    v: 7,\n  },\n  b: {\n    v: 7,\n  },\n  n: 7,\n}\n"),
    (SEQ, "csv", ".a[0] = .n | .b.c", "7,2\n"),
    (SEQ, "tsv", ".a[0] = .n | .b.c", "7\t2\n"),
    (TEXT, "uri", ".a.v = .n | .b.v", "q+r"),
    (TEXT, "base64", ".a.v = .n | .b.v", "cSBy"),
];

fn yaml_file(content: &str) -> Result<NamedTempFile> {
    let mut file = tempfile::Builder::new().suffix(".yaml").tempfile()?;
    file.write_all(content.as_bytes())?;
    Ok(file)
}

#[test]
fn ea_writes_the_shared_node_under_every_encoder_10100() -> Result<()> {
    for (doc, format, filter, want) in ROWS {
        let file = yaml_file(doc)?;
        let flag = format!("-o={format}");
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["ea", &flag])?;
        assert_eq!(
            (stdout.as_str(), code),
            (*want, 0),
            "`ea {flag} {filter}` over {doc:?}: {stderr}"
        );
    }
    Ok(())
}

/// A file that holds no document leaves the list with one.
#[test]
fn ea_counts_documents_not_files_under_an_encoder_10100() -> Result<()> {
    let (file, empty) = (yaml_file(MAP)?, yaml_file("")?);
    let (stdout, stderr, code) =
        run_yq_files(".a.v = .n", &[file.path(), empty.path()], &["ea", "-o=xml"])?;
    assert_eq!((stdout.as_str(), code), (MAP_XML, 0), "{stderr}");
    Ok(())
}

#[test]
fn ea_in_place_writes_the_shared_node_under_an_encoder_10100() -> Result<()> {
    for (flag, want) in [
        ("-o=xml", MAP_XML),
        ("-o=shell", "a_v=7\nb_v=7\nn=7\n"),
        ("-o=props", "a.v = 7\nb.v = 7\nn = 7\n"),
    ] {
        let file = yaml_file(MAP)?;
        let (stdout, stderr, code) =
            run_yq_files(".a.v = .n", &[file.path()], &["ea", "-i", flag])?;
        assert_eq!((stdout.as_str(), code), ("", 0), "{flag}: {stderr}");
        assert_eq!(std::fs::read_to_string(file.path())?, want, "{flag}");
    }
    Ok(())
}
