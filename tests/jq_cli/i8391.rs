//! #8391: builtins the call machine delegates must not write a shared value DAG out exponentially.
//!
//! After #7946 the re-index bridge runs a stage over a shared value DAG on the call machine
//! (`compile_for_value`). Before #8391, native leaves (`indices`, `to_entries`, `with_entries`,
//! `from_entries`, `map_values`, `del`, `pick`, `paths(f)`, ...) and several C builtins in
//! `emit_c_builtin` / `jv_get` delegated back through `delegate_eval` -> `eval_owned_input_bridge`,
//! writing the shared DAG out as JSON exponentially (killed at 2 GB for N=25).
//!
//! Every expected output and error message was captured from `/usr/bin/jq` 1.7.1 with `-nc`.

use anyhow::Result;

use crate::run_jq_full;

/// The three exact repros from #8391 at both N=25 and N=30 (where serializing the DAG would take
/// gigabytes), on both the shipped route and a direct call-machine route (`def f: .; ... | f`).
#[test]
fn issue_8391_repros_answer_at_once_at_n25_and_n30_8391() -> Result<()> {
    let cases: &[(&str, &str)] = &[
        // Exact N=25 repros from issue #8391.
        (
            "reduce range(25) as $i ({}; [., $i, .]) | indices(1)",
            "[]\n",
        ),
        (
            r#"reduce range(25) as $i ({"k":1}; {a: ., b: [., $i]}) | to_entries | .[0].key"#,
            "\"a\"\n",
        ),
        (
            "reduce range(25) as $i (1.5; {a: ., b: [., $i]}) | with_entries(.) | length",
            "2\n",
        ),
        // Same three repros at N=30 (2^30 leaves).
        (
            "reduce range(30) as $i ({}; [., $i, .]) | indices(1)",
            "[]\n",
        ),
        (
            r#"reduce range(30) as $i ({"k":1}; {a: ., b: [., $i]}) | to_entries | .[0].key"#,
            "\"a\"\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | with_entries(.) | length",
            "2\n",
        ),
        // Direct call-machine route (`def f: .;`) where the outer program compiles with native
        // leaves and `delegate_bound` hands off to `run_shared_value` past the 256 KiB probe.
        (
            "def f: .; reduce range(25) as $i ({}; [., $i, .]) | f | indices(1)",
            "[]\n",
        ),
        (
            r#"def f: .; reduce range(25) as $i ({"k":1}; {a: ., b: [., $i]}) | f | to_entries | .[0].key"#,
            "\"a\"\n",
        ),
        (
            "def f: .; reduce range(25) as $i (1.5; {a: ., b: [., $i]}) | f | with_entries(.) | length",
            "2\n",
        ),
        // Direct call-machine native leaf with a free variable (`TrackedVar` via `delegate_bound`).
        (
            "def f: .; 1 as $x | reduce range(25) as $i (1.5; {a: ., b: [., $i]}) | f | with_entries(.value = $x) | length",
            "2\n",
        ),
        (
            "def f: .; reduce range(25) as $i ({}; [., $i, .]) | f | . as $x | indices([$x[0]])",
            "[0,2]\n",
        ),
    ];

    for &(filter, want_out) in cases {
        let (stdout, stderr, code) = run_jq_full(&["-nc", filter], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want_out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Related delegated builtins (`index`, `rindex`, `from_entries`, `with_entries` updates,
/// `map_values`, `del`, `pick`, `keys`, `has`, `contains`, `inside`, `bsearch`, `sort_by`,
/// `group_by`, `unique_by`, `min_by`, `max_by`, `reverse`, `flatten`, `paths(f)`, `pow`,
/// datetime slicing, `env`) over N=25 and N=30 shared DAGs.
#[test]
fn related_delegated_builtins_over_shared_dags_answer_at_once_8391() -> Result<()> {
    let cases: &[(&str, &str)] = &[
        ("reduce range(30) as $i ({}; [., $i, .]) | index(29)", "1\n"),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | rindex(29)",
            "1\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | index(1)",
            "null\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | rindex(1)",
            "null\n",
        ),
        ("reduce range(30) as $i ({}; [., $i, .]) | .[[29]]", "[1]\n"),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | . as $x | indices([$x[0]])",
            "[0,2]\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | indices("a") | type"#,
            "\"object\"\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | index("b") | type"#,
            "\"object\"\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | rindex("b")"#,
            "29\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | with_entries(.key |= "x_" + .) | keys"#,
            "[\"x_a\",\"x_b\"]\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | with_entries(.key += "_y") | keys"#,
            "[\"a_y\",\"b_y\"]\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | with_entries(.value //= 0) | keys",
            "[\"a\",\"b\"]\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | with_entries(.value = 1) | .a",
            "1\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | to_entries | from_entries | keys",
            "[\"a\",\"b\"]\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | to_entries | map(.key)",
            "[0,1,2]\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | map_values(type)",
            "{\"a\":\"object\",\"b\":\"array\"}\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | del(.a) | keys",
            "[\"b\"]\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | del(.a, .b) | keys",
            "[]\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | pick(.a) | keys",
            "[\"a\"]\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | pick(.a, .b) | keys",
            "[\"a\",\"b\"]\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | keys",
            "[0,1,2]\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | keys_unsorted",
            "[0,1,2]\n",
        ),
        ("reduce range(30) as $i ({}; [., $i, .]) | has(1)", "true\n"),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | contains([29])",
            "true\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | inside([1])",
            "false\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | bsearch(1)",
            "-1\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | sort_by(type) | map(type)",
            "[\"array\",\"array\",\"number\"]\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | group_by(type) | map(length)",
            "[2,1]\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | unique_by(type) | map(type)",
            "[\"array\",\"number\"]\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | min_by(type) | type",
            "\"array\"\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | max_by(type) | type",
            "\"number\"\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | reverse | length",
            "3\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | flatten(0) | length",
            "3\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | flatten(1) | length",
            "7\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | first(paths(numbers)) | length",
            "30\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | first(leaf_paths) | length",
            "30\n",
        ),
        ("reduce range(30) as $i ({}; [., $i, .]) | pow(2; 3)", "8\n"),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | [isinfinite, isnan, isnormal, isfinite]",
            "[false,false,false,false]\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | [2024,0,1,0,0,0,0,0,.] | mktime",
            "1704067200\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | [2024,0,1,0,0,0,0,0,.] | strftime("%Y-%m-%d")"#,
            "\"2024-01-01\"\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | env | type",
            "\"object\"\n",
        ),
    ];

    for &(filter, want_out) in cases {
        let (stdout, stderr, code) = run_jq_full(&["-nc", filter], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want_out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

/// Error-raising delegated builtins over both N=3 (exact parity against `/usr/bin/jq` 1.7.1) and
/// N=30 (constant-time, constant-memory completion without serializing the shared DAG).
#[test]
fn delegated_builtin_errors_over_shared_dags_match_jq_and_stay_bounded_8391() -> Result<()> {
    // Exact N=3 parity against `/usr/bin/jq` 1.7.1.
    let small_cases: &[(&str, &str)] = &[
        (
            "reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | indices(1)",
            "jq: error (at <unknown>): Cannot index object with number\n",
        ),
        (
            r#"reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | index("a")"#,
            "jq: error (at <unknown>): Cannot index object with number\n",
        ),
        (
            r#"reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | rindex("a")"#,
            "jq: error (at <unknown>): Cannot index object with object\n",
        ),
        (
            "reduce range(3) as $i ({}; [., $i, .]) | from_entries",
            "jq: error (at <unknown>): Cannot index array with string \"key\"\n",
        ),
        (
            "reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | from_entries",
            "jq: error (at <unknown>): Cannot use null (null) as object key\n",
        ),
        (
            "reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | sort",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) cannot be sorted, as it is not an array\n",
        ),
        (
            "reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | min",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) and object ({\"a\":{\"a\":{...) cannot be iterated over\n",
        ),
        (
            "reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | max",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) and object ({\"a\":{\"a\":{...) cannot be iterated over\n",
        ),
        (
            "reduce range(3) as $i ({}; [., $i, .]) | contains({})",
            "jq: error (at <unknown>): array ([[[{},0,{}]...) and object ({}) cannot have their containment checked\n",
        ),
        (
            "reduce range(3) as $i ({}; [., $i, .]) | inside({})",
            "jq: error (at <unknown>): object ({}) and array ([[[{},0,{}]...) cannot have their containment checked\n",
        ),
        (
            r#"reduce range(3) as $i ({}; [., $i, .]) | halt_error("x")"#,
            "jq: error (at <unknown>): array ([[[{},0,{}]...) halt_error/1: number required\n",
        ),
        (
            "reduce range(3) as $i ({}; [., $i, .]) | pow(.; 2)",
            "jq: error (at <unknown>): array ([[[{},0,{}]...) number required\n",
        ),
        (
            r#"reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | format("csv")"#,
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) cannot be csv-formatted, only array\n",
        ),
        (
            "reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | @csv",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) cannot be csv-formatted, only array\n",
        ),
        (
            "reduce range(3) as $i ({}; [., $i, .]) | @base64d",
            "jq: error (at <unknown>): string (\"[[[{},0,{}...) is not valid base64 data\n",
        ),
        (
            r#"reduce range(3) as $i ({}; [., $i, .]) | format("base64d")"#,
            "jq: error (at <unknown>): string (\"[[[{},0,{}...) is not valid base64 data\n",
        ),
        (
            "reduce range(3) as $i (1.5; {a: ., b: [., $i]}) | @base64d",
            "jq: error (at <unknown>): string (\"{\\\"a\\\":{\\\"...) is not valid base64 data\n",
        ),
    ];

    for &(filter, want_err) in small_cases {
        let (stdout, stderr, code) = run_jq_full(&["-nc", filter], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", want_err, 5),
            "{filter}"
        );
    }

    // N=30 error cases must complete instantaneously with identical truncated error wording.
    let deep_cases: &[(&str, &str)] = &[
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | indices(1)",
            "jq: error (at <unknown>): Cannot index object with number\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | index("a")"#,
            "jq: error (at <unknown>): Cannot index object with number\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | rindex("a")"#,
            "jq: error (at <unknown>): Cannot index object with object\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | from_entries",
            "jq: error (at <unknown>): Cannot index array with string \"key\"\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | from_entries",
            "jq: error (at <unknown>): Cannot use null (null) as object key\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | has("a")"#,
            "jq: error (at <unknown>): Cannot check whether array has a string key\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | has(1)",
            "jq: error (at <unknown>): Cannot check whether object has a number key\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | contains({})",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) and object ({}) cannot have their containment checked\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | inside({})",
            "jq: error (at <unknown>): object ({}) and array ([[[[[[[[[[[...) cannot have their containment checked\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | sort",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) cannot be sorted, as it is not an array\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | min",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) and object ({\"a\":{\"a\":{...) cannot be iterated over\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | max",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) and object ({\"a\":{\"a\":{...) cannot be iterated over\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | unique",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) and array ([[{\"a\":{\"a\"...) cannot be sorted, as they are not both arrays\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | setpath(1; 2)",
            "jq: error (at <unknown>): Path must be specified as an array\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | startswith("a")"#,
            "jq: error (at <unknown>): startswith() requires string inputs\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | endswith("a")"#,
            "jq: error (at <unknown>): endswith() requires string inputs\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | split(",")"#,
            "jq: error (at <unknown>): split input and separator must be strings\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | gmtime",
            "jq: error (at <unknown>): gmtime() requires numeric inputs\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | localtime",
            "jq: error (at <unknown>): localtime() requires numeric inputs\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | mktime",
            "jq: error (at <unknown>): mktime requires array inputs\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | mktime",
            "jq: error (at <unknown>): mktime requires parsed datetime inputs\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | strftime("%Y")"#,
            "jq: error (at <unknown>): strftime/1 requires parsed datetime inputs\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | strftime(1)",
            "jq: error (at <unknown>): strftime/1 requires a string format\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | strptime("%Y")"#,
            "jq: error (at <unknown>): strptime/1 requires string inputs and arguments\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | modulemeta",
            "jq: error (at <unknown>): modulemeta input module name must be a string\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | format("bad")"#,
            "jq: error (at <unknown>): bad is not a valid format\n",
        ),
        (
            r#"reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | format("csv")"#,
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) cannot be csv-formatted, only array\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | @csv",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) cannot be csv-formatted, only array\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | @base64d",
            "jq: error (at <unknown>): string (\"[[[[[[[[[[...) is not valid base64 data\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | format("base64d")"#,
            "jq: error (at <unknown>): string (\"[[[[[[[[[[...) is not valid base64 data\n",
        ),
        (
            "reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | @base64d",
            "jq: error (at <unknown>): string (\"{\\\"a\\\":{\\\"...) is not valid base64 data\n",
        ),
        (
            "def f: .; reduce range(30) as $i ({}; [., $i, .]) | f | @base64d",
            "jq: error (at <unknown>): string (\"[[[[[[[[[[...) is not valid base64 data\n",
        ),
        (
            "def f: .; reduce range(30) as $i (1.5; {a: ., b: [., $i]}) | f | @csv",
            "jq: error (at <unknown>): object ({\"a\":{\"a\":{...) cannot be csv-formatted, only array\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | halt_error("x")"#,
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) halt_error/1: number required\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | pow(.; 2)",
            "jq: error (at <unknown>): array ([[[[[[[[[[[...) number required\n",
        ),
        (
            r#"reduce range(30) as $i ({}; [., $i, .]) | .[{"start":"x"}]"#,
            "jq: error (at <unknown>): Array/string slice indices must be integers\n",
        ),
        (
            "reduce range(30) as $i ({}; [., $i, .]) | . as $k | {}[$k]",
            "jq: error (at <unknown>): Cannot index object with array\n",
        ),
    ];

    for &(filter, want_err) in deep_cases {
        let (stdout, stderr, code) = run_jq_full(&["-nc", filter], None)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", want_err, 5),
            "{filter}"
        );
    }
    Ok(())
}
