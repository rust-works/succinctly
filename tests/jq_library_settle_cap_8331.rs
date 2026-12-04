//! #8331, through the library with the call machine off (`set_call_machine(false)`): a call that
//! yields past `SETTLED_OUTPUT_CAP` (32) outputs and then raises, read through `try`, `?`, `limit`,
//! `first`, `label`/`break`, `as`, an operator and an object, answers as jq 1.7.1 does
//! (`/usr/bin/jq -nc`), through the owned-value and the cursor entries. The switch is
//! process-wide, so this file holds a single test.

use succinctly::jq::eval_generic::{eval_with_cursor_using, GenericResult};
use succinctly::jq::{
    eval, parse, set_call_machine, with_stack_budget, JqSemantics, OwnedValue, QueryResult,
};
use succinctly::json::JsonIndex;

/// A def `own` yielding `m` outputs (`1, 1, 2, ..., m - 1`) and then raising `end`.
fn own(m: usize) -> String {
    let mut chain = String::from("1");
    for i in 1..m {
        chain = format!("try ({chain} + (0, error(\"x\"))) catch {i}");
    }
    format!("def own: ({chain}, error(\"end\"));")
}

fn owned(v: &succinctly::json::StandardJson<'_, Vec<u64>>) -> OwnedValue {
    succinctly::jq::eval_generic::to_owned::<JqSemantics, _>(v).expect("decodes")
}

/// Each output as compact JSON, one per line, or the error's message.
fn through_eval(program: &str) -> String {
    let expr = parse(program).expect("parses");
    let json = b"null";
    let index = JsonIndex::build(json);
    let join = |vs: Vec<String>| vs.iter().map(|v| format!("{v}\n")).collect::<String>();
    match eval::<Vec<u64>, JqSemantics>(&expr, index.root(json)) {
        QueryResult::One(v) => join(vec![owned(&v).to_json()]),
        QueryResult::OneCursor(c) => join(vec![owned(&c.value()).to_json()]),
        QueryResult::Many(vs) => join(vs.iter().map(|v| owned(v).to_json()).collect()),
        QueryResult::Owned(v) => join(vec![v.to_json()]),
        QueryResult::ManyOwned(vs) => join(vs.iter().map(OwnedValue::to_json).collect()),
        QueryResult::None => String::new(),
        QueryResult::Error(e) => format!("error: {}", e.message),
        other => panic!("{other:?}"),
    }
}

/// The same through the generic evaluator's cursor entry.
fn through_cursor(program: &str) -> String {
    let expr = parse(program).expect("parses");
    let json = b"null";
    let index = JsonIndex::build(json);
    let join = |vs: Vec<String>| vs.iter().map(|v| format!("{v}\n")).collect::<String>();
    match eval_with_cursor_using::<JqSemantics, _>(&expr, index.root(json)) {
        GenericResult::One(v) => join(vec![owned(&v).to_json()]),
        GenericResult::OneCursor(c) => join(vec![owned(&c.value()).to_json()]),
        GenericResult::Many(vs) => join(vs.iter().map(|v| owned(v).to_json()).collect()),
        GenericResult::ManyCursor(cs) => {
            join(cs.iter().map(|c| owned(&c.value()).to_json()).collect())
        }
        GenericResult::Owned(v) => join(vec![v.to_json()]),
        GenericResult::ManyOwned(vs) => join(vs.iter().map(OwnedValue::to_json).collect()),
        GenericResult::None => String::new(),
        GenericResult::Error(e) => format!("error: {}", e.message),
        other => panic!("{other:?}"),
    }
}

/// `(outputs, form, jq's stdout)`: the rows of `tests/jq_cli/i8331.rs` that end without an error.
const ROWS: &[(usize, &str, &str)] = &[
    (31, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (31, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31]\n"),
    (31, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n"),
    (31, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (31, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (31, "first(own | . + 1)", "2\n"),
    (31, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n"),
    (31, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n"),
    (31, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,\"c\"]\n"),
    (31, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n"),
    (31, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n"),
    (31, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c:end\"]\n"),
    (31, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n"),
    (31, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n\"c\"\n"),
    (32, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n"),
    (32, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n"),
    (32, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n"),
    (32, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n"),
    (32, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n"),
    (32, "first(own | . + 1)", "2\n"),
    (32, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n"),
    (32, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (32, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,\"c\"]\n"),
    (32, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (32, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (32, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c:end\"]\n"),
    (32, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n"),
    (32, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n\"c\"\n"),
    (33, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,\"c\"]\n"),
    (33, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33]\n"),
    (33, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n"),
    (33, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33]\n"),
    (33, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n"),
    (33, "first(own | . + 1)", "2\n"),
    (33, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n"),
    (33, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (33, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,64,\"c\"]\n"),
    (33, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n"),
    (33, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,\"c\"]\n"),
    (33, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c:mid\"]\n"),
    (33, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n"),
    (33, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n33\n\"c\"\n"),
    (100, "[try (own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100,\"c\"]\n"),
    (100, "[(own | . + 1)?]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,100]\n"),
    (100, "[limit(5; own | . + 1)]", "[2,2,3,4,5]\n"),
    (100, "[try limit(33; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33]\n"),
    (100, "[try limit(32; own | . + 1) catch \"c\"]", "[2,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32]\n"),
    (100, "first(own | . + 1)", "2\n"),
    (100, "[label $l | try (own | if . == 31 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,\"c\"]\n"),
    (100, "[label $l | try (own | if . == 32 then break $l else . end) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c\"]\n"),
    (100, "[try (own as $x | $x * 2) catch \"c\"]", "[2,2,4,6,8,10,12,14,16,18,20,22,24,26,28,30,32,34,36,38,40,42,44,46,48,50,52,54,56,58,60,62,64,66,68,70,72,74,76,78,80,82,84,86,88,90,92,94,96,98,100,102,104,106,108,110,112,114,116,118,120,122,124,126,128,130,132,134,136,138,140,142,144,146,148,150,152,154,156,158,160,162,164,166,168,170,172,174,176,178,180,182,184,186,188,190,192,194,196,198,\"c\"]\n"),
    (100, "[try (own + 0) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,\"c\"]\n"),
    (100, "[try ({a: own} | .a) catch \"c\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,32,33,34,35,36,37,38,39,40,41,42,43,44,45,46,47,48,49,50,51,52,53,54,55,56,57,58,59,60,61,62,63,64,65,66,67,68,69,70,71,72,73,74,75,76,77,78,79,80,81,82,83,84,85,86,87,88,89,90,91,92,93,94,95,96,97,98,99,\"c\"]\n"),
    (100, "[try (own | if . == 32 then error(\"mid\") else . end) catch \"c:\\(.)\"]", "[1,1,2,3,4,5,6,7,8,9,10,11,12,13,14,15,16,17,18,19,20,21,22,23,24,25,26,27,28,29,30,31,\"c:mid\"]\n"),
    (100, "[try [own | . + 1] catch \"c\"]", "[\"c\"]\n"),
    (100, "try (own | . + 1) catch \"c\"", "2\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n16\n17\n18\n19\n20\n21\n22\n23\n24\n25\n26\n27\n28\n29\n30\n31\n32\n33\n34\n35\n36\n37\n38\n39\n40\n41\n42\n43\n44\n45\n46\n47\n48\n49\n50\n51\n52\n53\n54\n55\n56\n57\n58\n59\n60\n61\n62\n63\n64\n65\n66\n67\n68\n69\n70\n71\n72\n73\n74\n75\n76\n77\n78\n79\n80\n81\n82\n83\n84\n85\n86\n87\n88\n89\n90\n91\n92\n93\n94\n95\n96\n97\n98\n99\n100\n\"c\"\n"),
];

#[test]
fn a_call_that_yields_past_the_cap_and_then_raises_reads_as_jq_does_in_the_library_8331() {
    set_call_machine(false);
    // As the CLI runs a program: on a thread with a large stack, registered as the budget.
    const STACK: usize = 256 * 1024 * 1024;
    std::thread::Builder::new()
        .stack_size(STACK)
        .spawn(|| {
            with_stack_budget(STACK, || {
                for &(m, form, want) in ROWS {
                    let program = format!("{} {form}", own(m));
                    assert_eq!(through_eval(&program), want, "eval, {m} outputs: {form}");
                    assert_eq!(
                        through_cursor(&program),
                        want,
                        "cursor, {m} outputs: {form}"
                    );
                }
            });
        })
        .expect("spawns")
        .join()
        .expect("every row answers as jq does");
    set_call_machine(true);
}
