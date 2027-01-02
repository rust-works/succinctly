//! #10234: `load_xml` and `load_props` keep the default decoder options, whatever `--xml-*` and
//! `--properties-array-brackets` flags the run has, while `from_xml`, `from_props` and `-p` apply
//! them. Every expected value is captured from yq v4.53.3.

use std::process::Command;

use anyhow::Result;
use tempfile::TempDir;

const XML: &str = "<?xml version=\"1.0\"?>\n<!DOCTYPE foo SYSTEM \"x.dtd\">\n\
<ns:a xmlns:ns=\"u\" k=\"v\">  t <b>1</b><ns:c>2</ns:c></ns:a>\n";

const PROPS: &str = "a.0 = x\nb[0] = y\n";

const XML_LOADED: &str = "{\"+p_xml\":\"version=\\\"1.0\\\"\",\
\"+directive\":\"DOCTYPE foo SYSTEM \\\"x.dtd\\\"\",\
\"ns:a\":{\"+content\":\"t\",\"+@xmlns:ns\":\"u\",\"+@k\":\"v\",\"b\":\"1\",\"ns:c\":\"2\"}}\n";

const PROPS_LOADED: &str = "{\"a\":[\"x\"],\"b[0]\":\"y\"}\n";

fn run(args: &[&str]) -> Result<(String, i32)> {
    let dir = TempDir::new()?;
    std::fs::write(dir.path().join("x.xml"), XML)?;
    std::fs::write(dir.path().join("x.properties"), PROPS)?;
    let output = Command::new(env!("CARGO_BIN_EXE_succinctly"))
        .current_dir(dir.path())
        .args(["yq", "-o=json", "-I=0"])
        .args(args)
        .output()?;
    Ok((
        String::from_utf8(output.stdout)?,
        output.status.code().unwrap_or(-1),
    ))
}

#[test]
fn load_xml_ignores_the_xml_flags() -> Result<()> {
    for flag in [
        "--xml-attribute-prefix=_",
        "--xml-content-name=C",
        "--xml-proc-inst-prefix=P",
        "--xml-directive-name=D",
        "--xml-keep-namespace=false",
        "--xml-raw-token=false",
        "--xml-skip-directives",
        "--xml-skip-proc-inst",
        "--xml-strict-mode",
    ] {
        let (stdout, code) = run(&["-n", flag, "load_xml(\"x.xml\")"])?;
        assert_eq!((stdout.as_str(), code), (XML_LOADED, 0), "{flag}");
    }
    Ok(())
}

#[test]
fn load_props_ignores_array_brackets() -> Result<()> {
    let (stdout, code) = run(&[
        "-n",
        "--properties-array-brackets",
        "load_props(\"x.properties\")",
    ])?;
    assert_eq!((stdout.as_str(), code), (PROPS_LOADED, 0));
    Ok(())
}

#[test]
fn the_string_decoders_still_apply_the_flags() -> Result<()> {
    let (stdout, code) = run(&[
        "-n",
        "--xml-attribute-prefix=_",
        "load_str(\"x.xml\") | from_xml | .\"ns:a\" | ._k",
    ])?;
    assert_eq!((stdout.as_str(), code), ("\"v\"\n", 0));
    let (stdout, code) = run(&[
        "-n",
        "--properties-array-brackets",
        "load_str(\"x.properties\") | from_props | .b",
    ])?;
    assert_eq!((stdout.as_str(), code), ("[\"y\"]\n", 0));
    Ok(())
}
