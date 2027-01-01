//! #10175: yq's `fromjson` is the same operator as `from_json`, so it decodes its text as YAML:
//! numbers keep their spelling, a repeated key stays, and traversal straight after the bare word
//! is refused. Each expectation is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

const CFG: &str = "cfg: |\n  {\"ratio\": 1.50, \"cap\": 2.0}\n";

#[test]
fn test_fromjson_keeps_number_spellings_through_an_update_10175() -> Result<()> {
    let (out, code) = run_yq_stdin(".cfg |= (fromjson | .n = 1 | tojson)", CFG, &[])?;
    assert_eq!(code, 0);
    assert_eq!(
        out,
        "cfg: |\n  {\n    \"ratio\": 1.50,\n    \"cap\": 2.0,\n    \"n\": 1\n  }\n"
    );
    Ok(())
}

#[test]
fn test_fromjson_reads_as_from_json_does_10175() -> Result<()> {
    let args = ["-o=json", "-I=0"];
    for (filter, input, expected) in [
        ("fromjson", "'{\"a\":1,\"a\":2}'\n", "{\"a\":1,\"a\":2}\n"),
        ("fromjson", "'a: 1'\n", "{\"a\":1}\n"),
        ("fromjson()", "'{\"b\":1}'\n", "{\"b\":1}\n"),
        ("(fromjson).b", "'{\"b\":1}'\n", "1\n"),
        ("fromjson | .b", "'{\"b\":1}'\n", "1\n"),
        (".a | [.] | .[0] | fromjson", "a: ~\n", "null\n"),
    ] {
        let (out, code) = run_yq_stdin(filter, input, &args)?;
        assert_eq!((out.as_str(), code), (expected, 0), "{filter} on {input:?}");
    }
    // A null node comes back with its own spelling.
    let (out, code) = run_yq_stdin(".a | [.] | .[0] | fromjson", "a: ~\n", &[])?;
    assert_eq!((out.as_str(), code), ("~\n", 0));
    Ok(())
}

#[test]
fn test_nothing_traverses_a_bare_fromjson_10175() -> Result<()> {
    for filter in ["fromjson.b", "fromjson[0]"] {
        let (out, err, code) = run_yq_stdin_with_stderr(filter, "'{\"b\":1}'\n", &[])?;
        assert_eq!((out.as_str(), code), ("", 1), "{filter}: {err}");
        assert!(err.contains("bad expression"), "{filter}: {err}");
    }
    Ok(())
}

#[test]
fn test_a_quoted_merge_key_stays_a_key_of_the_decoded_mapping_10175() -> Result<()> {
    let doc = "'{\"<<\":{\"a\":1},\"b\":2}'\n";
    for decode in ["fromjson", "from_json", "from_yaml"] {
        for (filter, expected) in [
            ("keys", "[\"<<\",\"b\"]\n"),
            ("length", "2\n"),
            (
                "to_entries",
                "[{\"key\":\"<<\",\"value\":{\"a\":1}},{\"key\":\"b\",\"value\":2}]\n",
            ),
        ] {
            let filter = format!("{decode} | {filter}");
            let (out, code) = run_yq_stdin(&filter, doc, &["-o=json", "-I=0"])?;
            assert_eq!((out.as_str(), code), (expected, 0), "{filter}");
        }
    }
    Ok(())
}
