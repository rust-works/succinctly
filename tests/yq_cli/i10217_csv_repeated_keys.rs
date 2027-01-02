//! #10217: CSV and TSV output of an array of mappings names a repeated key of the first mapping
//! once per entry and takes each row's first entry for a key. Expectations are captured from `yq`
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const DUP: &str = "- {a: 1, b: 2, a: 3}\n";
const ROWS_DOC: &str =
    "- {a: 1, b: 2, a: 3}\n- {b: 4}\n- {b: 5, a: 6, a: 7}\n- {a: 8, z: 1}\n- {}\n";

#[test]
fn repeated_keys_are_columns_and_cells_are_first_entries() -> Result<()> {
    let table: &[(&str, &str, &[&str], &str)] = &[
        (DUP, ".", &["-o=csv"], "a,b,a\n1,2,1\n"),
        (DUP, ".", &["-o=tsv"], "a\tb\ta\n1\t2\t1\n"),
        (DUP, "@csv", &[], "a,b,a\n1,2,1\n"),
        (DUP, "@tsv", &[], "a\tb\ta\n1\t2\t1\n"),
        (DUP, "to_csv", &[], "a,b,a\n1,2,1\n"),
        (DUP, "to_tsv", &[], "a\tb\ta\n1\t2\t1\n"),
        (
            ROWS_DOC,
            ".",
            &["-o=csv"],
            "a,b,a\n1,2,1\n,4,\n6,5,6\n8,,8\n,,\n",
        ),
        // Only the first entry of a key has to be a scalar.
        (
            "- {a: 1}\n- {a: 2, a: [1]}\n",
            ".",
            &["-o=csv"],
            "a\n1\n2\n",
        ),
        ("- {a: 1, a: {x: 1}}\n", ".", &["-o=csv"], "a,a\n1,1\n"),
        (
            "a,b,a\n1,2,3\n4,5,6\n",
            ".",
            &["-p=csv", "-o=csv"],
            "a,b,a\n1,2,1\n4,5,4\n",
        ),
    ];
    for &(doc, filter, args, want) in table {
        let (out, code) = run_yq_stdin(filter, doc, args)?;
        assert_eq!((out.as_str(), code), (want, 0), "{filter} {args:?} {doc:?}");
    }
    Ok(())
}

#[test]
fn first_entry_of_a_key_that_is_a_collection_is_refused() -> Result<()> {
    for doc in ["- {a: 1}\n- {a: [1], a: 2}\n", "- {a: [1], a: 1}\n"] {
        let (out, code) = run_yq_stdin(".", doc, &["-o=csv"])?;
        assert_eq!((out.as_str(), code), ("", 1), "{doc:?}");
    }
    Ok(())
}
