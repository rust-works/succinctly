//! #8491: a computed index key after an explicit fan-out pipe or inside `map(...)` reads the
//! first node of the list, matching yq v4.53.3.
//!
//! - yq's pipe (`|`) passes the whole list of nodes produced by its left side into its right side
//!   once, and `map(f)` splats its input node and evaluates `f` once over that list (`[.[] | f]`).
//! - Operators that pass the whole list through (`IndexExpr`, parens, `?`, `,`, `|`, `with_dtf`,
//!   `del(...)`, and the target path of `|=`, compound assignments `+=`/`-=`/`*=`, `with`, and
//!   metadata assignments) therefore evaluate a computed index key once over the list's first node,
//!   and hoist inner fan-out key contexts (`.[] | .l[].a[.i]`, `(.x, .y) | .l[].a[.i]`) to the
//!   outer list's first inner node.
//! - Operators that iterate per candidate (`=`, `select`, binary ops, array/object constructions,
//!   `as`, `map`, `map_values`, and the update body of `with`/`|=`) stop outer list propagation and
//!   keep their per-node reading.
//! - Single-output left sides and `jq` mode stay untouched; multi-document `--eval-all` reads the
//!   first node across all documents (#8497).
//!
//! Every yq row was captured live from yq v4.53.3 (`-o=json -I=0` unless noted), and every
//! jq-mode row from jq 1.7.1.

use std::io::Write;
use std::process::{Command, Stdio};

use anyhow::Result;
use tempfile::NamedTempFile;

use crate::{run_jq_stdin_with_stderr, run_yq_files, run_yq_stdin_with_stderr};

/// The document from #8491's issue body.
const DOC: &str = "l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]\n";

/// The nested-list document from #8491 comment #1.
const NESTED_LIST: &str =
    "[{l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]}, {l: [{a: [5, 6], i: 0}, {a: [7, 8]}]}]\n";

/// Two sibling containers holding lists, for `(.x, .y) | .l[].a[.i]`.
const SIBLING_LISTS: &str = "x: {l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]}\n\
                             y: {l: [{a: [5, 6], i: 0}, {a: [7, 8]}]}\n";

/// Document with two arrays and two index fields per item, for union and multi-target tests.
const TWO_KEYS: &str =
    "l: [{a: [1, 2], b: [10, 20], i: 1, j: 0}, {a: [3, 4], b: [30, 40], i: 0, j: 1}]\n";

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for (filter, out) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &["-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}

fn check_files(texts: &[&str], args: &[&str], rows: &[(&str, &str, &str, i32)]) -> Result<()> {
    let files: Vec<NamedTempFile> = texts
        .iter()
        .map(|text| {
            let mut file = NamedTempFile::new()?;
            write!(file, "{text}")?;
            Ok(file)
        })
        .collect::<Result<_>>()?;
    let paths: Vec<&std::path::Path> = files.iter().map(NamedTempFile::path).collect();
    for (filter, out, err, want_code) in rows {
        let (stdout, stderr, code) = run_yq_files(filter, &paths, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (*out, *err, *want_code),
            "{filter} over {texts:?} with {args:?}"
        );
    }
    Ok(())
}

/// Core #8491 reads: explicit pipes, chained identity/select pipes, `map(...)`, position reads,
/// splat keys, single-output left sides, and once-stage resets.
#[test]
fn computed_key_after_explicit_pipe_and_map_reads_first_node_8491() -> Result<()> {
    check(
        DOC,
        &[
            ("[.l[].a[.i]]", "[2,4]\n"),
            ("[.l[] | .a[.i]]", "[2,4]\n"),
            (".l | map(.a[.i])", "[2,4]\n"),
            (".l[] | .a[.i]", "2\n4\n"),
            (".l[] | . | .a[.i]", "2\n4\n"),
            (".l[] | (.a[.i])", "2\n4\n"),
            (".l[] | .a[.i]?", "2\n4\n"),
            (".l[] | .a[.i] | . + 10", "12\n14\n"),
            (".l | map(.a[.i] | . + 10)", "[12,14]\n"),
            ("[.l[] | select(.i >= 0) | .a[.i]]", "[2,4]\n"),
            ("[.l[] | select(.i == 0) | .a[.i]]", "[3]\n"),
            (".l | map(select(.i == 0) | .a[.i])", "[3]\n"),
            (
                "[.l[] | .a[.i] | path]",
                "[[\"l\",0,\"a\",1],[\"l\",1,\"a\",1]]\n",
            ),
            ("[.l[] | .a[.i] | key]", "[1,1]\n"),
            ("[.l[] | .a[.i] | parent]", "[[1,2],[3,4]]\n"),
            (".l | map(.a[.i] | key)", "[1,1]\n"),
            ("[.l[] | .a[.zz]]", "[1,2,3,4]\n"),
            (".l | map(.a[.zz])", "[1,2,3,4]\n"),
            ("[.l[] | .a[(.i, 0)]]", "[2,1,4,3]\n"),
            (".l[] | .[\"a\"][.i]", "2\n4\n"),
            (".l[] | (.a)[.i]", "2\n4\n"),
            (".l[] | .a[0:][.i]", "2\n4\n"),
            (".l[] | .i = 0 | .a[.i]", "1\n3\n"),
            (".l[] | .i |= 0 | .a[.i]", "1\n3\n"),
            (".l[] | with_dtf(\"2006\"; .a[.i])", "2\n4\n"),
            (".l | map(with_dtf(\"2006\"; .a[.i]))", "[2,4]\n"),
            (".l as $l | $l[] | .a[.i]", "2\n4\n"),
            (".l as $l | $l | map(.a[.i])", "[2,4]\n"),
            (".l[] | select(false) | (.a[.i], 5)", "5\n"),
        ],
    )?;

    // Empty list, mapping input to `map`/`map_values`, and non-container inputs to `map`.
    check(
        "l: []\n",
        &[
            ("[.l[] | .a[.i]]", "[]\n"),
            (".l | map(.a[.i])", "[]\n"),
            (
                "{\"a\": [1, 2], \"i\": 1} as $v | .l[] | $v | .a[.i]",
                "2\n",
            ),
            (
                "{\"a\": [1, 2], \"i\": 1} as $v | .l[] | ($v | .a[.i])",
                "2\n",
            ),
            (
                "{\"a\": [1, 2], \"i\": 1} as $v | .l[] | (. | $v) | .a[.i]",
                "2\n",
            ),
            (
                "{\"a\": [1, 2], \"i\": 1} as $v | .l[] | with_dtf(\"2006\"; . | $v) | .a[.i]",
                "2\n",
            ),
            (
                "[{\"a\": [1, 2], \"i\": 1}, {\"a\": [3, 4], \"i\": 0}] as $v \
                 | .l[] | (. | $v | .[]) | .a[.i]",
                "2\n4\n",
            ),
        ],
    )?;
    // Wrapped `env(...)` once-stages also reset the fan-out prefix on an empty list.
    for filter in [
        ".l[] | (. | env(V_8491)) | .a[.i]",
        ".l[] | with_dtf(\"2006\"; . | env(V_8491)) | .a[.i]",
    ] {
        let mut child = Command::new(env!("CARGO_BIN_EXE_succinctly"))
            .args(["yq", "-o=json", "-I=0", filter])
            .env("V_8491", "{\"a\": [1, 2], \"i\": 1}")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()?;
        child
            .stdin
            .take()
            .expect("piped stdin")
            .write_all(b"l: []\n")?;
        let output = child.wait_with_output()?;
        assert_eq!(
            (
                String::from_utf8(output.stdout)?,
                String::from_utf8(output.stderr)?,
                output.status.code().unwrap_or(-1),
            ),
            ("2\n".to_string(), String::new(), 0),
            "{filter}"
        );
    }
    check(
        "m: {x: {a: [1, 2], i: 1}, y: {a: [3, 4], i: 0}}\n",
        &[
            (".m | map(.a[.i])", "[2,4]\n"),
            (".m | map_values(.a[.i])", "{\"x\":2,\"y\":3}\n"),
            (".m | .[] | .a[.i]", "2\n4\n"),
        ],
    )?;
    for (doc, want) in [
        ("null\n", "[]\n"),
        ("[]\n", "[]\n"),
        ("{}\n", "{}\n"),
        ("5\n", "5\n"),
    ] {
        check(doc, &[("map(.a[.i])", want)])?;
    }

    // Single-output left sides stay per-node; union left sides read the first branch's key.
    check(
        "x: {a: [5, 6], i: 1}\ny: {a: [7, 8], i: 0}\n",
        &[
            (".x | .a[.i]", "6\n"),
            (".y | .a[.i]", "7\n"),
            ("(.x, .y) | .a[.i]", "6\n8\n"),
        ],
    )?;

    // String-interpolated computed key after pipe and inside `map`.
    check(
        "l: [{a: {\"0\": 10, \"1\": 20}, i: 1}, {a: {\"0\": 30, \"1\": 40}, i: 0}]\n",
        &[
            (".l[] | .a[\"\\(.i)\"]", "20\n40\n"),
            (".l | map(.a[\"\\(.i)\"])", "[20,40]\n"),
        ],
    )
}

/// Nested fan-outs (#8491 comment #1), chained computed keys, nested field steps, 2D brackets,
/// unions on the RHS, and created-field keys after explicit pipes and `map`.
#[test]
fn nested_fan_out_and_chained_pipes_read_outer_first_node_8491() -> Result<()> {
    check(
        NESTED_LIST,
        &[
            (".[] | .l[].a[.i]", "2\n4\n6\n8\n"),
            ("[.[] | .l[].a[.i]]", "[2,4,6,8]\n"),
            (".[] | .l[] | .a[.i]", "2\n4\n6\n8\n"),
            (".[] | (.l[].a[.i])", "2\n4\n6\n8\n"),
            (".[] | .l | .[].a[.i]", "2\n4\n6\n8\n"),
            (".[] | .l | .[] | .a[.i]", "2\n4\n6\n8\n"),
            ("map(.l[].a[.i])", "[2,4,6,8]\n"),
            ("map(.l[] | .a[.i])", "[2,4,6,8]\n"),
            // `map` iterates per candidate from its outer pipe, so each `.l` maps independently.
            (".[] | .l | map(.a[.i])", "[2,4]\n[5,7]\n"),
            ("map(.l | map(.a[.i]))", "[[2,4],[5,7]]\n"),
        ],
    )?;

    check(
        SIBLING_LISTS,
        &[
            ("(.x, .y) | .l[].a[.i]", "2\n4\n6\n8\n"),
            ("[(.x, .y) | .l[].a[.i]]", "[2,4,6,8]\n"),
            ("(.x, .y) | .l[] | .a[.i]", "2\n4\n6\n8\n"),
            ("(.x, .y) | .l | map(.a[.i])", "[2,4]\n[5,7]\n"),
        ],
    )?;

    // When the first outer element's inner list is empty, the first inner node comes from the next.
    check(
        "[{l: []}, {l: [{a: [5, 6], i: 0}, {a: [7, 8], i: 1}]}]\n",
        &[
            (".[] | .l[].a[.i]", "5\n7\n"),
            (".[] | .l[] | .a[.i]", "5\n7\n"),
        ],
    )?;

    // Chained computed keys across pipes and `map`.
    check(
        "l: [{a: [{b: [10, 20], j: 0}, {b: [30, 40], j: 1}], i: 1}, \
         {a: [{b: [50, 60], j: 1}, {b: [70, 80], j: 0}], i: 0}]\n",
        &[
            (".l[] | .a[.i] | .b[.j]", "40\n80\n"),
            (".l[] | (.a[.i] | .b[.j])", "40\n80\n"),
            (".l[].a[.i].b[.j]", "40\n80\n"),
            (".l | map(.a[.i] | .b[.j])", "[40,80]\n"),
            (".l | map(.a[.i].b[.j])", "[40,80]\n"),
        ],
    )?;

    // Nested field step vs bracket/paren target after a pipe.
    check(
        "l: [{x: {a: [1, 2], i: 1}, i: 0}, {x: {a: [3, 4], i: 0}, i: 1}]\n",
        &[
            (".l[] | .x.a[.i]", "2\n4\n"),
            (".l[] | .x | .a[.i]", "2\n4\n"),
            (".l[] | .x[\"a\"][.i]", "1\n3\n"),
            (".l[] | (.x.a)[.i]", "1\n3\n"),
            (".l | map(.x.a[.i])", "[2,4]\n"),
            (".l | map(.x | .a[.i])", "[2,4]\n"),
        ],
    )?;

    // 2D brackets and nested `(.x.a[.j])[.i]`.
    check(
        "l: [{a: [[1, 2], [3, 4]], i: 1, j: 0}, {a: [[5, 6], [7, 8]], i: 0, j: 1}]\n",
        &[
            (".l[] | .a[.i][.j]", "3\n7\n"),
            (".l[] | (.a[.i])[.j]", "3\n7\n"),
            (".l | map(.a[.i][.j])", "[3,7]\n"),
        ],
    )?;
    check(
        "l: [{x: {a: [[1, 2], [3, 4]], j: 1}, i: 0}, {x: {a: [[5, 6], [7, 8]], j: 0}, i: 1}]\n",
        &[
            (".l[] | (.x.a[.j])[.i]", "3\n7\n"),
            (".l | map((.x.a[.j])[.i])", "[3,7]\n"),
        ],
    )?;

    // Union on RHS, array elements with `.[length - 1]`, and created-field keys.
    check(
        TWO_KEYS,
        &[
            ("[.l[] | (.a[.i], .b[.j])]", "[2,4,10,30]\n"),
            (".l | map(.a[.i], .b[.j])", "[2,4,10,30]\n"),
        ],
    )?;
    check(
        "l: [[10, 20, 30], [40, 50]]\n",
        &[
            (".l[] | .[length - 1]", "30\nnull\n"),
            (".l | map(.[length - 1])", "[30,null]\n"),
        ],
    )?;
    check(
        "m: [{}, {w: [7, 8]}]\n",
        &[
            ("[.m[] | .w[length]]", "[null,8]\n"),
            (".m | map(.w[length])", "[null,8]\n"),
            (".m[] | (.w)[length]", "null\n8\n"),
            (
                ".m[] | .w[length] |= 1",
                "{\"w\":[null,1]}\n{\"w\":[7,1]}\n",
            ),
            (
                ".m[] | (.w)[length] |= 1",
                "{\"w\":[null,1]}\n{\"w\":[7,1]}\n",
            ),
        ],
    )?;
    check(
        "[{m: []}, {m: [{}, {w: [7, 8]}]}]\n",
        &[
            (".[] | .m[].w[length]", "null\n8\n"),
            (".[] | .m[] | .w[length]", "null\n8\n"),
        ],
    )?;

    // Wildcard field steps (`.x*`, `.*`) match each node's own keys rather than item 0's, while
    // computed keys after them still read the wildcard fan-out's first node.
    check(
        "l: [{x1: 1, y: 10}, {x2: 2, y: 20}]\n",
        &[
            (".l[] | .x*", "1\n2\n"),
            (".l | map(.x*)", "[1,2]\n"),
            (".l[] | del(.x*)", "{\"y\":10}\n{\"y\":20}\n"),
            (
                ".l[] | .x* |= . + 1",
                "{\"x1\":2,\"y\":10}\n{\"x2\":3,\"y\":20}\n",
            ),
        ],
    )?;
    check(
        "l: [{x1: {a: [1, 2], i: 1}}, {x2: {a: [3, 4], i: 0}}]\n",
        &[(".l[] | .x* | .a[.i]", "2\n4\n")],
    )?;
    check(
        "a1: {a: [1, 2], i: 1}\na2: {a: [3, 4], i: 0}\n",
        &[(".* | .a[.i]", "2\n4\n")],
    )?;

    // Nested fan-out over a parenthesised pipe / `map(...)` whose first stage holds a `%key
    // context` binding hoists both the inner and outer bindings to the outer fan-out.
    check(
        "[{l: [{a: [1, 2], i: 1}]}, {l: [{a: [{b: [10, 20], j: 0}, {b: [30, 40], j: 1}], i: 0}]}]\n",
        &[
            (".[] | (.l[].a[.i] | select(tag == \"!!map\") | .b[.j])", "40\n"),
            (
                "map(.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
                "[40]\n",
            ),
        ],
    )?;
    check(
        "[{l: [{a: [1, 2], i: 1}]}, \
         {l: [{a: [{b: [10, 20], j: 0}, {b: [30, 40], j: 1}], i: 0}, \
              {a: [{b: [50, 60], j: 1}, {b: [70, 80], j: 0}], i: 0}]}]\n",
        &[
            (
                ".[] | (.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
                "40\n80\n",
            ),
            (
                "map(.l[].a[.i] | select(tag == \"!!map\") | .b[.j])",
                "[40,80]\n",
            ),
        ],
    )
}

/// Write forms and per-candidate operators after explicit pipes and inside `map(...)`.
///
/// In yq v4.53.3: `|=`, `+=`, `-=`, `*=`, `del`, and `with`'s path evaluate over the whole list
/// (first node's key), while plain `=`, `select`, binary ops, array/object constructions, `as`,
/// and the body of `with`/`|=` iterate per candidate (each node's own key).
#[test]
fn write_and_per_candidate_forms_after_pipe_and_map_8491() -> Result<()> {
    check(
        DOC,
        &[
            // Whole-list write forms (first node's key `i = 1`).
            (
                "(.l[] | .a[.i]) = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n",
            ),
            (
                ".l[] | .a[.i] |= 9",
                "{\"a\":[1,9],\"i\":1}\n{\"a\":[3,9],\"i\":0}\n",
            ),
            (
                ".l[] | .a[.i] |= . + 10",
                "{\"a\":[1,12],\"i\":1}\n{\"a\":[3,14],\"i\":0}\n",
            ),
            (
                "(.l[] | .a[.i]) |= . + 10",
                "{\"l\":[{\"a\":[1,12],\"i\":1},{\"a\":[3,14],\"i\":0}]}\n",
            ),
            (
                ".l |= map(.a[.i] |= . + 10)",
                "{\"l\":[{\"a\":[1,12],\"i\":1},{\"a\":[3,14],\"i\":0}]}\n",
            ),
            (
                ".l[] | .a[.i] += 10",
                "{\"a\":[1,12],\"i\":1}\n{\"a\":[3,14],\"i\":0}\n",
            ),
            (
                ".l[] | .a[.i] -= 1",
                "{\"a\":[1,1],\"i\":1}\n{\"a\":[3,3],\"i\":0}\n",
            ),
            (
                ".l[] | .a[.i] *= 2",
                "{\"a\":[1,4],\"i\":1}\n{\"a\":[3,8],\"i\":0}\n",
            ),
            (
                ".l | map(.a[.i] += 10)",
                "[{\"a\":[1,12],\"i\":1},{\"a\":[3,14],\"i\":0}]\n",
            ),
            (
                ".l[] | del(.a[.i])",
                "{\"a\":[1],\"i\":1}\n{\"a\":[3],\"i\":0}\n",
            ),
            (
                "del(.l[] | .a[.i])",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n",
            ),
            (
                ".l |= map(del(.a[.i]))",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n",
            ),
            (
                "with(.l[] | .a[.i]; . = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n",
            ),
            (
                "with(.l; .[] | .a[.i] |= 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n",
            ),
            (
                "with(.l; .[] | del(.a[.i]))",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n",
            ),
            (
                ".l[] | with(.a[.i]; . = 9)",
                "{\"a\":[1,9],\"i\":1}\n{\"a\":[3,9],\"i\":0}\n",
            ),
            (
                ".l | map(with(.a[.i]; . = 9))",
                "[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]\n",
            ),
            (
                ".l[] | with_dtf(\"2006\"; .a[.i] |= 9)",
                "{\"a\":[1,9],\"i\":1}\n{\"a\":[3,9],\"i\":0}\n",
            ),
            // Per-candidate operators (each node reads its own `.i`).
            (
                ".l[] | .a[.i] = 9",
                "{\"a\":[1,9],\"i\":1}\n{\"a\":[9,4],\"i\":0}\n",
            ),
            (
                ".l |= map(.a[.i] = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[9,4],\"i\":0}]}\n",
            ),
            (
                "with(.l[]; .a[.i] = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[9,4],\"i\":0}]}\n",
            ),
            (
                "with(.l[]; .a[.i] |= . + 10)",
                "{\"l\":[{\"a\":[1,12],\"i\":1},{\"a\":[13,4],\"i\":0}]}\n",
            ),
            (
                "with(.l[]; del(.a[.i]))",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[4],\"i\":0}]}\n",
            ),
            (
                ".l[] |= (.a[.i] = 9)",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[9,4],\"i\":0}]}\n",
            ),
            (
                ".l[] |= (.a[.i] |= . + 10)",
                "{\"l\":[{\"a\":[1,12],\"i\":1},{\"a\":[13,4],\"i\":0}]}\n",
            ),
            (
                ".l[] |= del(.a[.i])",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[4],\"i\":0}]}\n",
            ),
            ("[.l[] | select(.a[.i] == 2)]", "[{\"a\":[1,2],\"i\":1}]\n"),
            ("[.l[] | select(.a[.i] == 3)]", "[{\"a\":[3,4],\"i\":0}]\n"),
            ("[.l[] | select(.a[.i] == 4)]", "[]\n"),
            (".l[] | (.a[.i] + 10)", "12\n13\n"),
            (".l | map(.a[.i] + 10)", "[12,13]\n"),
            (".l[] | [.a[.i]]", "[2]\n[3]\n"),
            ("[.l[] | {\"x\": .a[.i]}]", "[{\"x\":2},{\"x\":3}]\n"),
            (".l[] | .a[.i] // 99", "2\n3\n"),
            (".l[] | . as $x | .a[.i]", "2\n3\n"),
        ],
    )?;

    // Nested fan-outs: `=` stops outer propagation while `|=` and `del` propagate across both.
    check(
        NESTED_LIST,
        &[
            (
                ".[] | .l[].a[.i] = 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}\n",
            ),
            (
                ".[] | .l[].a[.i] |= 9",
                "{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}\n",
            ),
            (
                ".[] | del(.l[].a[.i])",
                "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]}\n\
                 {\"l\":[{\"a\":[5],\"i\":0},{\"a\":[7]}]}\n",
            ),
            (
                "map(.l[].a[.i] = 9)",
                "[{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]},\
                  {\"l\":[{\"a\":[9,6],\"i\":0},{\"a\":[9,8]}]}]\n",
            ),
            (
                "map(.l[].a[.i] |= 9)",
                "[{\"l\":[{\"a\":[1,9],\"i\":1},{\"a\":[3,9],\"i\":0}]},\
                  {\"l\":[{\"a\":[5,9],\"i\":0},{\"a\":[7,9]}]}]\n",
            ),
            (
                "map(del(.l[].a[.i]))",
                "[{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[3],\"i\":0}]},\
                  {\"l\":[{\"a\":[5],\"i\":0},{\"a\":[7]}]}]\n",
            ),
        ],
    )?;

    // Multi-target `|=` and `del` and chained updates after a pipe and inside `map`.
    check(
        TWO_KEYS,
        &[
            (
                ".l[] | (.a[.i], .b[.j]) |= 9",
                "{\"a\":[1,9],\"b\":[9,20],\"i\":1,\"j\":0}\n\
                 {\"a\":[3,9],\"b\":[9,40],\"i\":0,\"j\":1}\n",
            ),
            (
                ".l[] | del(.a[.i], .b[.j])",
                "{\"a\":[1],\"b\":[20],\"i\":1,\"j\":0}\n\
                 {\"a\":[3],\"b\":[40],\"i\":0,\"j\":1}\n",
            ),
            (
                ".l[] | .a[.i] |= 9 | .b[.j] |= 99",
                "{\"a\":[1,9],\"b\":[99,20],\"i\":1,\"j\":0}\n\
                 {\"a\":[3,9],\"b\":[99,40],\"i\":0,\"j\":1}\n",
            ),
            (
                ".l | map(.a[.i] |= 9 | .b[.j] |= 99)",
                "[{\"a\":[1,9],\"b\":[99,20],\"i\":1,\"j\":0},\
                  {\"a\":[3,9],\"b\":[99,40],\"i\":0,\"j\":1}]\n",
            ),
        ],
    )?;

    // Key-name metadata assignments: plain `=` is per-candidate in yq, while `|=` and
    // parenthesised pipe targets are whole-list; non-key metadata writes (`tag =`, `style =`) are
    // whole-list even with `=`.
    check(
        "l: [{a: {x: 1, y: 2}, i: \"y\"}, {a: {x: 3, y: 4}, i: \"x\"}]\n",
        &[
            (
                ".l[] | (.a[.i] | key) = \"z\"",
                "{\"a\":{\"x\":1,\"z\":2},\"i\":\"y\"}\n{\"a\":{\"z\":3,\"y\":4},\"i\":\"x\"}\n",
            ),
            (
                ".l[] | (.a[.i] | key) |= \"z\"",
                "{\"a\":{\"x\":1,\"z\":2},\"i\":\"y\"}\n{\"a\":{\"x\":3,\"z\":4},\"i\":\"x\"}\n",
            ),
            (
                "(.l[] | .a[.i] | key) = \"z\"",
                "{\"l\":[{\"a\":{\"x\":1,\"z\":2},\"i\":\"y\"},{\"a\":{\"x\":3,\"z\":4},\"i\":\"x\"}]}\n",
            ),
            (
                "(.l[].a[.i] | key) = \"z\"",
                "{\"l\":[{\"a\":{\"x\":1,\"z\":2},\"i\":\"y\"},{\"a\":{\"x\":3,\"z\":4},\"i\":\"x\"}]}\n",
            ),
            (
                ".l | map((.a[.i] | key) = \"z\")",
                "[{\"a\":{\"x\":1,\"z\":2},\"i\":\"y\"},{\"a\":{\"z\":3,\"y\":4},\"i\":\"x\"}]\n",
            ),
            (
                ".l | map((.a[.i] | key) |= \"z\")",
                "[{\"a\":{\"x\":1,\"z\":2},\"i\":\"y\"},{\"a\":{\"x\":3,\"z\":4},\"i\":\"x\"}]\n",
            ),
        ],
    )?;
    check(
        DOC,
        &[(
            ".l[] | .a[.i] tag = \"!!str\"",
            "{\"a\":[1,\"2\"],\"i\":1}\n{\"a\":[3,\"4\"],\"i\":0}\n",
        )],
    )?;

    // Recursive descent `..` followed by a computed-key read or update.
    check(
        "x: {a: [1, 2], i: 1}\ny: {a: [3, 4], i: 0}\n",
        &[
            ("[.. | select(has(\"a\")) | .a[.i]]", "[2,4]\n"),
            (
                "(.. | select(has(\"a\")) | .a[.i]) |= 9",
                "{\"x\":{\"a\":[1,9],\"i\":1},\"y\":{\"a\":[3,9],\"i\":0}}\n",
            ),
            (
                ".. | select(has(\"a\")) | .a[.i] |= 9",
                "{\"a\":[1,9],\"i\":1}\n{\"a\":[3,9],\"i\":0}\n",
            ),
        ],
    )
}

/// YAML flow/block style preservation for `map(...)`, metadata writes, and `-i` in-place comment
/// preservation for parenthesised pipe writes.
#[test]
fn yaml_style_and_inplace_comments_preserved_8491() -> Result<()> {
    for (doc, filter, want) in [
        (
            "l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]\n",
            ".l | map(.a[.i])",
            "[2, 4]\n",
        ),
        (
            "l:\n  - a: [1, 2]\n    i: 1\n  - a: [3, 4]\n    i: 0\n",
            ".l | map(.a[.i])",
            "- 2\n- 4\n",
        ),
        (
            "l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]\n",
            "(.l[] | .a[.i]) style = \"single\"",
            "l: [{a: [1, '2'], i: 1}, {a: [3, '4'], i: 0}]\n",
        ),
        (
            "l:\n  - a:\n      - 1\n      - 2\n    i: 1\n  - a:\n      - 3\n      - 4\n    i: 0\n",
            ".l[] | .a[.i] style = \"single\"",
            "a:\n  - 1\n  - '2'\ni: 1\na:\n  - 3\n  - '4'\ni: 0\n",
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (want, "", 0),
            "{filter}"
        );
    }

    let doc = "# top\nl:\n  - a: [1, 2] # first\n    i: 1\n  - a: [3, 4] # second\n    i: 0\n";
    for (filter, want) in [
        (
            "(.l[] | .a[.i]) = 9",
            "# top\nl:\n  - a: [1, 9] # first\n    i: 1\n  - a: [3, 9] # second\n    i: 0\n",
        ),
        (
            "(.l[] | .a[.i]) |= . + 10",
            "# top\nl:\n  - a: [1, 12] # first\n    i: 1\n  - a: [3, 14] # second\n    i: 0\n",
        ),
        (
            "del(.l[] | .a[.i])",
            "# top\nl:\n  - a: [1] # first\n    i: 1\n  - a: [3] # second\n    i: 0\n",
        ),
        (
            "with(.l[] | .a[.i]; . = 9)",
            "# top\nl:\n  - a: [1, 9] # first\n    i: 1\n  - a: [3, 9] # second\n    i: 0\n",
        ),
    ] {
        let mut file = NamedTempFile::new()?;
        write!(file, "{doc}")?;
        let (stdout, stderr, code) = run_yq_files(filter, &[file.path()], &["-i"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", "", 0),
            "{filter}"
        );
        assert_eq!(std::fs::read_to_string(file.path())?, want, "{filter}");
    }
    Ok(())
}

/// Non-rerunnable fan-out prefixes refuse cleanly, multi-document `--eval-all` reads the first
/// node across all documents (#8497), and `jq` mode is untouched.
#[test]
fn non_rerunnable_prefix_eval_all_and_jq_mode_8491() -> Result<()> {
    let refuse = "Error: succinctly yq: an index key after a stage that may answer several nodes \
                  reads yq's first node, which this stage cannot be run again to find\n";
    for (doc, filter, args) in [
        (
            DOC,
            "(.l[] | .t = now | del(.t)) | .a[.i]",
            &["-o=json", "-I=0"][..],
        ),
        (
            "l: [{m: [{a: [1, 2], i: 1}]}]\n",
            "(.l[] | .t = now | del(.t)) | .m[].a[.i]",
            &["-o=json", "-I=0"][..],
        ),
        (
            DOC,
            "def f: .l[]; f | .a[.i]",
            &["--jq-extensions", "-o=json", "-I=0"][..],
        ),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, args)?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            ("", refuse, 1),
            "{filter}"
        );
    }
    // A no-input key after a non-rerunnable prefix still succeeds.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr(
        "def f: .l[]; f | .a[0]",
        DOC,
        &["--jq-extensions", "-o=json", "-I=0"],
    )?;
    assert_eq!((stdout.as_str(), stderr.as_str(), code), ("1\n3\n", "", 0));

    // Multi-document `--eval-all` reads the first node over all documents for fan-out pipes while
    // `map(...)` evaluates per document (#8497); one document under `ea` and plain multi-document
    // runs without `ea` use each document's own first node.
    const E1: &str = "l: [{a: [1, 2], i: 1}, {a: [3, 4], i: 0}]\n";
    const E2: &str = "l: [{a: [5, 6], i: 0}, {a: [7, 8]}]\n";
    let ea = ["--eval-all", "-o=json", "-I=0"];
    check_files(
        &[E1, E2],
        &ea,
        &[
            (".l[] | .a[.i]", "2\n4\n6\n8\n", "", 0),
            (
                ".l[] | .a[.i] |= 9",
                "{\"a\":[1,9],\"i\":1}\n{\"a\":[3,9],\"i\":0}\n{\"a\":[5,9],\"i\":0}\n{\"a\":[7,9]}\n",
                "",
                0,
            ),
            (
                ".l[] | del(.a[.i])",
                "{\"a\":[1],\"i\":1}\n{\"a\":[3],\"i\":0}\n{\"a\":[5],\"i\":0}\n{\"a\":[7]}\n",
                "",
                0,
            ),
            (".l | map(.a[.i])", "[2,4]\n[5,7]\n", "", 0),
        ],
    )?;
    check_files(
        &[E1],
        &ea,
        &[
            (".l[] | .a[.i]", "2\n4\n", "", 0),
            (".l | map(.a[.i])", "[2,4]\n", "", 0),
        ],
    )?;
    check_files(
        &[E1, E2],
        &["-o=json", "-I=0"],
        &[
            (".l[] | .a[.i]", "2\n4\n5\n7\n", "", 0),
            (".l | map(.a[.i])", "[2,4]\n[5,7]\n", "", 0),
        ],
    )?;

    // `jq` mode (captured live from `/usr/bin/jq` 1.7.1) is completely untouched.
    let jq_doc1 = "{\"l\":[{\"a\":[1,2],\"i\":1},{\"a\":[3,4],\"i\":0}]}";
    let jq_doc2 = "[{\"l\":[{\"a\":[1,2],\"i\":1},{\"a\":[3,4],\"i\":0}]},\
                   {\"l\":[{\"a\":[5,6],\"i\":0},{\"a\":[7,8],\"i\":1}]}]";
    for (doc, filter, out, err, want_code) in [
        (jq_doc1, "[.l[] | .a[.i]]", "[2,3]\n", "", 0),
        (jq_doc1, ".l | map(.a[.i])", "[2,3]\n", "", 0),
        (
            jq_doc1,
            ".l[] | .a[.i] |= . + 10",
            "{\"a\":[1,12],\"i\":1}\n{\"a\":[13,4],\"i\":0}\n",
            "",
            0,
        ),
        (
            jq_doc1,
            ".l[] | del(.a[.i])",
            "{\"a\":[1],\"i\":1}\n{\"a\":[4],\"i\":0}\n",
            "",
            0,
        ),
        (
            jq_doc1,
            ".l |= map(del(.a[.i]))",
            "{\"l\":[{\"a\":[1],\"i\":1},{\"a\":[4],\"i\":0}]}\n",
            "",
            0,
        ),
        (
            jq_doc2,
            "[.[] | .l[].a[.i]]",
            "",
            "jq: error (at <stdin>:0): Cannot index array with null\n",
            5,
        ),
    ] {
        let (stdout, stderr, code) = run_jq_stdin_with_stderr(filter, doc, &["-c"])?;
        assert_eq!(
            (stdout.as_str(), stderr.as_str(), code),
            (out, err, want_code),
            "{filter}"
        );
    }
    Ok(())
}
