//! #9060: yq takes `sh` as a name of the shell format, `properties` as one of the props format and
//! `yml` as one of YAML, on input too. The expected text was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

#[test]
fn every_name_of_the_shell_format_writes_the_same_assignments() -> Result<()> {
    for format in ["shell", "s", "sh"] {
        let (stdout, code) = run_yq_stdin(".", "a: 1\nb: [x, 'y z']\n", &["-o", format])?;
        assert_eq!(code, 0, "-o {format}");
        assert_eq!(stdout, "a=1\nb_0=x\nb_1='y z'\n", "-o {format}");
    }
    Ok(())
}

#[test]
fn yml_and_properties_name_the_yaml_and_props_formats() -> Result<()> {
    for (args, want) in [
        (&["-o", "yml"][..], "a: 1\n"),
        (&["-p", "yml"][..], "a: 1\n"),
        (&["-o", "properties"][..], "a = 1\n"),
    ] {
        let (stdout, code) = run_yq_stdin(".", "a: 1\n", args)?;
        assert_eq!((stdout.as_str(), code), (want, 0), "{args:?}");
    }
    Ok(())
}
