use alloc::collections::BTreeMap;

use super::*;
use crate::jq::parse;
use crate::jq::share_stats::{self, Kind};
use crate::json::JsonIndex;

fn ints(n: i64) -> Vec<u8> {
    let body: Vec<String> = (0..n).map(|i| i.to_string()).collect();
    format!("[{}]", body.join(",")).into_bytes()
}

fn objs(n: i64) -> Vec<u8> {
    let body: Vec<String> = (0..n).map(|i| format!("{{\"a\":{i},\"b\":{i}}}")).collect();
    format!("[{}]", body.join(",")).into_bytes()
}

/// Evaluate `filter` over `json`, dropping the result inside the
/// measurement (so a copy hiding in a drop path would be counted too --
/// drops never copy), and assert the forced copies it made, by kind. A
/// mismatch prints every recording site, which is the audit list.
#[track_caller]
fn assert_forced(json: &[u8], filter: &str, expected: &[(Kind, u64)]) {
    let index = JsonIndex::build(json);
    let cursor = index.root(json);
    let expr = parse(filter).unwrap();
    let (ok, recorded) = share_stats::measure(|| {
        let result = eval_full::<Vec<u64>, JqSemantics>(&expr, cursor);
        let ok = !matches!(result, QueryResult::Error(_));
        drop(result);
        ok
    });
    assert!(ok, "{filter} errored");
    let mut by_kind = BTreeMap::new();
    for (site, n) in &recorded {
        *by_kind.entry(site.kind).or_insert(0) += n;
    }
    let expected: BTreeMap<Kind, u64> = expected.iter().copied().collect();
    let sites: String = recorded
        .iter()
        .map(|(s, n)| format!("{n:>8}  {:<16} {}:{}\n", s.kind.label(), s.file, s.line))
        .collect();
    assert_eq!(
        by_kind, expected,
        "{filter}: forced copies by site:\n{sites}"
    );
}

/// #3138: a `reduce` whose UPDATE assigns into the accumulator hands
/// the state to [`owned_assign_step`] unshared, so 1,000 steps force no
/// copy on write at all.
///
/// Each of these has a computed-key target. From #5223 to #5243 a key that
/// was not a bare variable made the target dynamic, so it ran on the
/// path-mode interpreter, which copies the accumulator on every step (the
/// fold went quadratic). A key that only computes a value is static again,
/// and this pins that it stays on the in-place route.
#[test]
fn fold_assign_step_copies_nothing_3138() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"score\":{i}}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    assert_forced(&json, "reduce .[] as $r ({}; .[$r.name] = $r.score)", &[]);
    assert_forced(&json, "reduce .[] as $r ({}; .x[$r.name] += $r.score)", &[]);
    // #3978: the same assignment under an `as` bind copies nothing either.
    assert_forced(
        &json,
        "reduce .[] as $r ({}; $r.name as $n | .[$n] = $r.score)",
        &[],
    );
    assert_forced(
        &json,
        "reduce .[] as $r ({}; $r as $s | .[$s.name] = $s.score)",
        &[],
    );
    // #4005: an explicit `==`/`!=` on the loop variable marks it (#3896), and the
    // marker is read by value, so the accumulator is still written in place.
    assert_forced(&json, "reduce .[] as $r ({}; .[$r.name] = ($r == $r))", &[]);
    assert_forced(
        &json,
        "reduce .[] as $r ({}; .[$r.name] = ($r.name != $r.score))",
        &[],
    );
}

/// #7451: a fold step that appends or stores a container built by a builtin or a pipe from
/// nothing but the loop variable (`[$t | tostring | split("")]`, `[range(3)]`, `[[$t] |
/// sort]`) declined to the evaluator, whose `+` or write on the borrowed state copied the
/// accumulator on every step. The operand is now evaluated on `null`, and 1,000 steps force
/// no copy.
#[test]
fn fold_step_storing_an_input_free_operand_copies_nothing_7451() {
    let json = ints(1000);
    for filter in [
        r#"reduce .[] as $t ([]; . + [$t | tostring | split("")])"#,
        "reduce .[] as $t ([]; .[$t] = [range(3)])",
        "reduce .[] as $t ([]; . + [[$t] | sort])",
        "reduce .[] as $t ([]; . += [[$t] | sort])",
        "reduce .[] as $t ([]; .[length] = [range(2)])",
        "reduce .[] as $t ([]; setpath([$t]; [range(2)]))",
        "reduce .[] as $t ({}; .a += [[$t] | sort])",
        "reduce .[] as $t ({}; .n += 1 | .a += [[$t] | sort])",
        "reduce .[] as $t ([[], 0]; [.[0] + [[$t] | sort], .[1] + 1])",
        "reduce .[] as $t ([]; .[$t] = {a: [range(2)]})",
        "reduce .[] as $t ([]; . + [limit(2; range(5))])",
    ] {
        assert_forced(&json, filter, &[]);
    }
}

/// #7721: a fold step that stores an element read off a bound container with `getpath`
/// declined the in-place step, because the closed pipe had no `getpath` stage, and the
/// evaluator's `+` or write on the borrowed state copied the accumulator on every step. The
/// stage now walks the bound value, and 1,000 steps force no copy.
#[test]
fn fold_step_storing_a_getpath_read_copies_nothing_7721() {
    let json = ints(1000);
    for filter in [
        ". as $a | reduce range(length) as $i ([]; . + [$a | getpath([$i])])",
        r#". as $a | reduce range(length) as $i ({}; .["\($i)"] = ($a | getpath([$i])))"#,
        r#"{k: .} as $o | reduce range(length) as $i ([]; . + [$o | getpath(["k", $i])])"#,
        ". as $a | reduce range(length) as $i ([]; .[$i] = ($a | getpath([-1 - $i])))",
        ". as $a | [foreach range(length) as $i ([]; . + [$a | getpath([$i])]; length)] | length",
    ] {
        assert_forced(&json, filter, &[]);
    }
}

/// #7785: the same for a fold step that stores a `contains` answer over a bound container: the
/// closed pipe had no `contains` stage, the step declined, and the evaluator's `+` or write on
/// the borrowed state copied the accumulator on every step. 1,000 steps now force no copy.
#[test]
fn fold_step_storing_a_contains_answer_copies_nothing_7785() {
    let json = ints(1000);
    for filter in [
        ". as $a | reduce range(length) as $i ([]; . + [$a | contains([$i])])",
        r#". as $a | reduce range(length) as $i ({}; .["\($i)"] = ($a | contains([$i, 1])))"#,
        "{k: .} as $o | reduce range(length) as $i ([]; . + [$o | contains({k: [$i]})])",
        ". as $a | [foreach range(length) as $i ([]; . + [$a | contains([$i])]; length)] | length",
    ] {
        assert_forced(&json, filter, &[]);
    }
}

/// #5263: an operand that reads the accumulator -- the counting idiom's
/// `(. // 0) + 1`, a key such as `length` -- is evaluated on it before the
/// write, so the fold still hands the state to the write unshared and 1,000
/// steps force no copy. Each of these used to decline to the evaluator,
/// which copied the accumulator on every step.
#[test]
fn fold_state_reading_operands_copy_nothing_5263() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"score\":{i}}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    for filter in [
        "reduce .[] as $r ({}; .[$r.name] |= (. // 0) + 1)",
        // #5273: the default is the array that grows, so a first step copies nothing either.
        "reduce .[] as $r ({}; .[$r.name] |= (. // []) + [$r.score, $r])",
        "reduce .[] as $r ({}; .[$r.name] |= if . == null then 1 else . + 1 end)",
        "reduce .[] as $r ({}; .total |= (. // 0) + $r.score)",
        "reduce .[] as $r ([]; .[length] = $r.score)",
        "reduce .[] as $r ([]; .[length] += 1)",
        "reduce .[] as $r ({}; .[$r.name] = length)",
        "reduce .[] as $r ({}; .[length | tostring] = $r.score)",
        "[foreach .[] as $r ([]; .[length] = $r.score; length)] | length",
        // A call to a parameterless `def` whose body is such a shape.
        "def inc: (. // 0) + 1; reduce .[] as $r ({}; .[$r.name] |= inc)",
        // `setpath(P; V)` writes in place like `.[P] = V`.
        "reduce .[] as $r ({}; setpath([$r.name]; $r.score))",
        "reduce .[] as $r ({}; setpath([$r.name, \"n\"]; $r.score))",
        "reduce .[] as $r ([]; setpath([length]; $r.score))",
        // #5279: a branch of an `if` is a step of its own, a chain of `+` is applied link by
        // link to the moved state, and a field is extended where it lies.
        "reduce .[] as $r ([]; if $r.score % 3 == 0 then .[:-1] else . + [$r.score] end)",
        "reduce .[] as $r ([]; if length > 100 then .[1:] else . + [$r.score] end)",
        "reduce .[] as $r (\"\"; . + $r.name + \",\")",
        // `. += X`: the whole state is the target.
        "reduce .[] as $r ([]; . += [$r.score])",
        "reduce .[] as $r ({}; . += {($r.name): $r.score})",
        "reduce .[] as $r (\"\"; . += $r.name)",
    ] {
        assert_forced(&json, filter, &[]);
    }
    // #5279: a field extended where it lies. The one copy is step one, where the field is
    // still the program's own literal; none of the 1,000 steps copies the field.
    assert_forced(
        &json,
        "reduce .[] as $r ({a: []}; .a += [$r.score])",
        &[(Kind::ArrayMakeMut, 1)],
    );
    assert_forced(&json, "reduce .[] as $r ([[]]; .[0] += [$r.score])", &[]);
    assert_forced(
        &json,
        "reduce .[] as $r ({a: {}}; .a += {($r.name): $r.score})",
        &[(Kind::ObjectMakeMut, 1)],
    );
    // #5271: an array operand (`[]`, `[a, b]`) is one value, so the step is taken. #7132: the
    // update's body is answered by the operand door, which builds `[.]` fresh and extends it,
    // so not even the one small array per step the step's own concatenation copied is copied.
    assert_forced(
        &json,
        "reduce .[] as $r ({}; .[$r.name] |= [.] + [$r.score])",
        &[],
    );
}

/// #5285: a pipe of assignments is applied to the moved state stage by stage, so the field
/// one of them extends is extended where it lies. Each of these used to run on a clone of the
/// state (`eval_owned_reindex_free`'s borrowed route), which copied the field every step.
#[test]
fn fold_pipe_of_assignments_copies_nothing_5285() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"score\":{i}}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    for filter in [
        "reduce .[] as $r (null; .l += [$r.score] | .n += 1)",
        "reduce .[] as $r (null; .n += 1 | .l += [$r.score])",
        "reduce .[] as $r ({}; .l += [$r.score] | .n += 1 | .m = (.n * 2))",
        "reduce .[] as $r ({}; .i += 1 | .a += [.i])",
        "reduce .[] as $r ({}; .o += {($r.name): $r.score} | .n += 1)",
        "reduce .[] as $r ({}; .s += $r.name | .n += 1)",
        "reduce .[] as $r (null; if $r.score > 5 then .l += [$r.score] | .n += 1 else . end)",
        // A stage the in-place step declines runs on the evaluator against the state so far;
        // the stages around it are still in place.
        "reduce .[] as $r (null; .l += [$r.score] | .p[0] = 1 | .n += 1)",
    ] {
        assert_forced(&json, filter, &[]);
    }
    // Seeded by a literal: the one copy is step one's, where the field is still the program's.
    assert_forced(
        &json,
        "reduce .[] as $r ({n: 0, l: []}; .l += [$r.score] | .n += 1)",
        &[(Kind::ArrayMakeMut, 1)],
    );
}

/// #5540: a step that stores a container loop variable runs in place with the fold's shared
/// marker (`Tracked::fold_share`), in a single assignment, in a state-reading filter and as a
/// non-first stage of a pipe. Each of the last two left the owned route when only the first
/// was taught the marker, and copied the accumulator on every step: 4x per doubling.
#[test]
fn fold_stores_of_a_container_loop_variable_copy_nothing_5540() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"tags\":[{i}]}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    for filter in [
        "reduce .[] as $r ([]; . + [$r])",
        "reduce .[] as $r ({}; .[$r.name] = $r)",
        "reduce .[] as $r ({}; . + {($r.name): $r})",
        "reduce .[] as $r ({}; .[$r.name] |= (. // $r))",
        "reduce .[] as $r ({}; .n += 1 | .rows += [$r])",
        "reduce .[] as $r ({}; .n += 1 | .l = .l + [$r])",
    ] {
        assert_forced(&json, filter, &[]);
    }
    // One small array per key, as `|= [.] + [$r.score]` above: none of the 1,000-key state.
    assert_forced(
        &json,
        "reduce .[] as $r ({}; .[$r.name] |= ((. // []) + [$r]))",
        &[(Kind::ArrayUnwrap, 1000)],
    );
}

/// #5288: an operand that reads the state into scalars (`[.i]`, `[.a, .b]`, `.n > 3`) is read
/// off the tree. The route it replaced serialised and re-indexed the whole state for every
/// step of a fold (`.a += [.i]` was quadratic, and 1.6 ms a step beside an untouched 100k-element
/// field), which no copy count shows -- so this counts the operands that still go through it.
/// Where it answers, it answers what the rebuilt route does, spelling included; where it
/// cannot promise that (an infinite float, a container read off the state, `%`) it declines.
#[test]
fn state_reading_operand_is_read_off_the_tree_5288() {
    let state = |json: &str| {
        let index = JsonIndex::build(json.as_bytes());
        crate::jq::eval_generic::to_owned_cursor::<JqSemantics, _>(&index.root(json.as_bytes()))
            .expect("decodes")
    };
    let operand = |filter: &str| parse(filter).expect("parses");
    let rebuilt = |expr: &Expr, state: &OwnedValue| {
        eval_owned_multi_first::<JqSemantics>(expr, state, Reentry::REBUILT)
            .expect("evaluates")
            .expect("one output")
    };
    let doc = r#"{"i":3,"j":"x","n":10,"b":true,"z":null,"s":"hello","o":{"x":7},"a":[1,2],"f":1.5,"e":1e3,"big":100000000000000000000,"lit":1.0,"neg":-4,"m":9007199254740992,"inf":1e1000,"g":0.1}"#;
    // (operand, whether it is answered from the tree).
    let rows: &[(&str, bool)] = &[
        (".i", true),
        (".j", true),
        (".zz", true),
        (".z", true),
        ("[.i]", true),
        ("[.i, .j]", true),
        ("[.zz]", true),
        ("[.b, .z, .s]", true),
        ("[.o.x]", true),
        ("[.neg]", true),
        ("[.n > 3]", true),
        ("[(.n > 3) and .b]", true),
        ("[.i | not]", true),
        ("[.o | .x]", true),
        ("[.i | type]", true),
        // A finite float, bare or a literal of any spelling, reads back from the rebuilt state as
        // itself (#2902), so it is read here too (#6528); an infinite one is not.
        (".f", true),
        ("[.f]", true),
        ("[.i, .f]", true),
        ("[.e]", true),
        ("[.big]", true),
        ("[.lit]", true),
        (".inf", false),
        ("[.inf]", false),
        // A container read off the state would share its storage with the state it is written to.
        (".a", false),
        ("[.a]", false),
        (".o", false),
        ("[.i, .o]", false),
        // Arithmetic of integers that a double holds exactly is computed here.
        ("[.i + 1]", true),
        ("[.i * .n - 2]", true),
        ("[(.i + .n) * 2]", true),
        (".neg - 1", true),
        // ...and so is arithmetic and division of finite floats, mixed with integers or not (#6528).
        ("[.f + 1]", true),
        ("[.f * .e - .g]", true),
        ("[.g + .g]", true),
        ("[.lit + 0]", true),
        ("[.lit * .f]", true),
        ("[.big + 1]", true),
        ("[.i / 2]", true),
        ("[.n / .f]", true),
        (".f - .neg", true),
        ("[.e * .e * .e]", true),
        // Past 2^53 jq's arithmetic is a double's, and the answer is a float read as one.
        ("[.m + 1]", true),
        ("[.m * 2]", true),
        // ...and nothing else: a string, `%`, a null operand, an infinite operand or result,
        // a division by zero.
        ("[.s + \"x\"]", false),
        ("[.i % 2]", false),
        ("[.f % 2]", false),
        ("[.f + null]", false),
        ("[.inf + 1]", false),
        ("[.inf - .inf]", false),
        ("[.e * 1e306]", false),
        ("[.f / 0]", false),
        ("[.f + .s]", false),
        ("[.z + 1]", false),
        ("[.zz + 1]", false),
        // `length` of the state, a container read off it, a string or `null` is a fresh count
        // (#6549); of a number or a boolean it is the evaluator's.
        ("length", true),
        ("[length]", true),
        (".a | length", true),
        ("[(.o | length), (.s | length)]", true),
        (".z | length", true),
        (".zz | length", true),
        ("(.a | length) + 1", true),
        ("[.o | .x | length]", false),
        (".i | length", false),
        (".b | length", false),
        (".f | length", false),
        (".a | .[0] | length", false),
    ];
    let state = state(doc);
    for (filter, direct) in rows {
        let expr = operand(filter);
        let answered = owned_state_operand_direct::<JqSemantics>(&expr, &state);
        assert_eq!(answered.is_some(), *direct, "{filter}");
        if let Some(value) = answered {
            let expected = rebuilt(&expr, &state);
            assert_eq!(value.to_json(), expected.to_json(), "{filter}");
            assert_eq!(value, expected, "{filter}");
        }
    }
    // The counter: a closed-for-width operand never touches the rebuilt route, however wide
    // the state is, and an operand that does needs it exactly once.
    let wide = state_with_width(100_000);
    let before = OPERAND_REBUILT.with(core::cell::Cell::get);
    for filter in ["[.i]", ".i", "[.i, .j]", "[.n > 3]"] {
        assert!(owned_assign_operand::<JqSemantics>(&operand(filter), &wide).is_some());
    }
    assert_eq!(OPERAND_REBUILT.with(core::cell::Cell::get), before);
    for filter in ["[.i + 1]", ".n * 2 - .i"] {
        assert!(owned_assign_operand::<JqSemantics>(&operand(filter), &wide).is_some());
    }
    assert_eq!(OPERAND_REBUILT.with(core::cell::Cell::get), before);
    assert!(owned_assign_operand::<JqSemantics>(&operand("[.i % 2]"), &wide).is_some());
    assert_eq!(OPERAND_REBUILT.with(core::cell::Cell::get), before + 1);
}

/// #6567: a computed key and a `//` default in an operand that reads the state
/// (`(.c[.k] // 0) + 1`, `.arr[.i] // 9`) are read off the tree. They were not in the shape a state
/// reads, so the fold's right side `.[$k] = (.[$k] // 0) + 1` went to the evaluator for the whole
/// assignment and re-indexed the state every step (0.20x of jq 1.7.1 at a hundred keys). Where the
/// direct route answers it answers what the rebuilt route does, spelling included; a key that is
/// not a string or an integer, a read that raises and a `//` whose left side raises decline.
#[test]
fn computed_key_and_alternative_operands_are_read_off_the_tree_6567() {
    let state = |json: &str| {
        let index = JsonIndex::build(json.as_bytes());
        crate::jq::eval_generic::to_owned_cursor::<JqSemantics, _>(&index.root(json.as_bytes()))
            .expect("decodes")
    };
    let operand = |filter: &str| parse(filter).expect("parses");
    let rebuilt = |expr: &Expr, state: &OwnedValue| {
        eval_owned_multi_first::<JqSemantics>(expr, state, Reentry::REBUILT)
            .expect("evaluates")
            .expect("one output")
    };
    let doc = r#"{"c":{"a":3,"b":0,"n":null,"f":false,"neg":-2,"s":"t","fl":1.5},"arr":[10,20,null,false],"k":"a","i":1,"j":-1,"s":"x","z":null,"fl":1.5,"o":{"p":{"q":7}},"t":true}"#;
    // (operand, whether it is answered from the tree).
    let rows: &[(&str, bool)] = &[
        // A string key into an object, a missing one, and a key that is itself read off the state.
        (".c[.k]", true),
        (".c[\"a\"]", true),
        (".c[\"zz\"]", true),
        (".c[.s]", true),
        ("[.c[.k]]", true),
        ("[.c[.k], .c[.s]]", true),
        (".o.p[\"q\"]", true),
        // A key that reads nothing of the state but is not in the pure grammar (`tostring`).
        (".c[(1 | tostring)]", true),
        ("(.c[(3 % 2 | tostring)] // 0) + 1", true),
        ("(.c[(\"A\" | ascii_downcase)] // 0) + 1", true),
        (".arr[(7 % 3)]", true),
        ("(.arr[(7 % 3)] // 0) + 1", true),
        (".c[(1 | tostring)] // 5", true),
        (".o[\"p\"][\"q\"]", true),
        (".z[\"a\"]", true),
        // An integer key into an array, a negative one, one past the end, one computed.
        (".arr[.i]", true),
        (".arr[.j]", true),
        (".arr[5]", true),
        (".arr[(.i + 1)]", true),
        (".arr[(.i - 3)]", true),
        (".z[.i]", true),
        // `//`: a truthy left side, `null`, `false`, `0` (truthy), a missing key, a left side
        // that is itself a read, and a right side that is read only when it is needed.
        (".c[.k] // 0", true),
        (".c[\"n\"] // 5", true),
        (".c[\"f\"] // 5", true),
        (".c[\"b\"] // 5", true),
        (".c[\"zz\"] // \"d\"", true),
        (".z // 3", true),
        (".zz // \"d\"", true),
        (".i // .zzz", true),
        ("(.z // .i)", true),
        (".z // .z // 7", true),
        (".arr[.i] // 9", true),
        (".arr[2] // 9", true),
        // The counting idiom's right side, and nested forms of it.
        ("(.c[.k] // 0) + 1", true),
        ("(.c[\"zz\"] // 0) + 1", true),
        ("(.c[\"n\"] // 0) * 2 - 1", true),
        ("[(.c[.k] // 0) + 1]", true),
        ("(.arr[.i] // 0) + (.arr[0] // 0)", true),
        ("((.o.p[\"q\"] // 0) + 1) * 2", true),
        ("(.c[.k] // 0.5) + 1", true),
        ("(.c[\"fl\"] // 0) + 1", true),
        // Declined: a key that is not a string or an integer, a read that raises, a left side
        // that raises, and a container read off the state.
        (".c[.fl]", false),
        (".c[.z]", false),
        (".c[.t]", false),
        (".c[.i]", false),
        (".arr[.k]", false),
        (".arr[.fl]", false),
        (".arr[(1.5 - 0.5)]", false),
        (".i[.k]", false),
        (".s[.i]", false),
        (".arr[null]", false),
        ("(.arr[.k]) // 1", false),
        ("(.i[.k] // 0) + 1", false),
        // `//` reads its right side only when the left is `null` or `false`.
        ("(.c[.k] // error(\"x\"))", true),
        ("(.c[\"n\"] // error(\"x\"))", false),
        (".c[.k] // .c", true),
        (".c[\"n\"] // .c", false),
        (".c", false),
        (".c[\"zz\"] // .c", false),
        (".arr[.i:]", false),
        ("(.c[.k] // 0) / 0", false),
    ];
    let doc_state = state(doc);
    let mut answered = 0;
    for (filter, direct) in rows {
        let expr = operand(filter);
        let got = owned_state_operand_direct::<JqSemantics>(&expr, &doc_state);
        assert_eq!(got.is_some(), *direct, "{filter}");
        if let Some(value) = got {
            answered += 1;
            let expected = rebuilt(&expr, &doc_state);
            assert_eq!(value.to_json(), expected.to_json(), "{filter}");
            assert_eq!(value, expected, "{filter}");
        }
    }
    assert!(answered > 30, "the rows must reach the arms: {answered}");
    // The counter: the counting idiom's right side never touches the rebuilt route, however
    // wide the state is.
    let big = (0..100_000)
        .map(|n| n.to_string())
        .collect::<Vec<_>>()
        .join(",");
    let wide = state(&format!(
        r#"{{"c":{{"a":3}},"k":"a","o":{{"p":1}},"s":"p","i":1,"z":null,"big":[{big}]}}"#
    ));
    let before = OPERAND_REBUILT.with(core::cell::Cell::get);
    for filter in [
        "(.c[.k] // 0) + 1",
        "(.o[.s] // 0) + 1",
        ".c[.k] // 0",
        "(.z // 0) + 1",
        "[(.i // 0) + 1]",
        ".big[.i]",
        "(.big[.i] // 0) + 1",
        "(.big[(.i + 5)] // 0) + 1",
        "(.c[(5 % 3 | tostring)] // 0) + 1",
        "(.o[(\"p\" | ascii_downcase)] // 0) + 1",
    ] {
        let got = owned_assign_operand::<JqSemantics>(&operand(filter), &wide);
        assert!(got.is_some(), "{filter}");
    }
    assert_eq!(OPERAND_REBUILT.with(core::cell::Cell::get), before);
}

/// #5288: an integer literal prints as it was written, so the direct route takes one only when
/// its text is the integer's own digits.
#[test]
fn canonical_integer_text_is_the_integers_own_digits_5288() {
    for (n, text, canonical) in [
        (5, "5", true),
        (0, "0", true),
        (-5, "-5", true),
        (i64::MAX, "9223372036854775807", true),
        (5, "+5", false),
        (5, "05", false),
        (0, "-0", false),
        (0, "00", false),
        (5, "5.0", false),
        (5, "5e0", false),
        (5, "", false),
        (5, "-", false),
        (6, "5", false),
    ] {
        assert_eq!(is_canonical_int_text(n, text), canonical, "{n} {text:?}");
    }
}

/// The state `{i: 3, j: "x", n: 10, big: [0, 1, ..]}` with `width` elements in `big`.
fn state_with_width(width: usize) -> OwnedValue {
    let big: Vec<OwnedValue> = (0..width as i64).map(OwnedValue::Int).collect();
    let mut map = IndexMap::new();
    map.insert("i".to_string(), OwnedValue::Int(3));
    map.insert("j".to_string(), OwnedValue::String("x".into()));
    map.insert("n".to_string(), OwnedValue::Int(10));
    map.insert("big".to_string(), OwnedValue::array_from(big));
    OwnedValue::Object(map.into())
}

/// #6538: a constructor step with no `.` member that extends its state's slots
/// (`{a: (.a + [x]), n: (.n + 1)}`) moves each slot out of the state for the `+`, so 1,000
/// steps copy no more than step one does, where the state is still the program's literal.
/// Through the bridge every step re-indexed the whole state, and the fold was quadratic.
#[test]
fn fold_constructor_growing_its_slots_copies_nothing_6538() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"score\":{i}}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    // The copies are step one's, of the program's own `[]`/`{}` literals; none is per step.
    for (filter, expected) in [
        (
            "reduce .[] as $r ({a: [], n: 0}; {a: (.a + [$r.score]), n: (.n + 1)})",
            &[(Kind::ArrayMakeMut, 1)][..],
        ),
        (
            "reduce .[] as $r ({a: [], b: []}; {a: (.a + [$r.score]), b: (.b + [$r.name])})",
            &[(Kind::ArrayMakeMut, 2)][..],
        ),
        (
            "reduce .[] as $r ([[], 0]; [.[0] + [$r.score], .[1] + 1])",
            &[][..],
        ),
        ("reduce .[] as $r ({s: \"\"}; {s: (.s + $r.name)})", &[][..]),
        (
            "reduce .[] as $r ({o: {}}; {o: (.o + {($r.name): $r.score})})",
            &[(Kind::ObjectMakeMut, 1)][..],
        ),
        (
            "reduce .[] as $r ({}; {a: ((.a // []) + [$r.score])})",
            &[][..],
        ),
    ] {
        assert_forced(&json, filter, expected);
    }
}

/// #6549: the same holds for a slot further down (`{a: {b: (.a.b + [x])}}`), a `+` chain
/// (`.a + [x] + [0]`) and a member that counts the slot (`n: (.a | length)`) beside the one
/// that grows it: 1,000 steps copy no more than step one does, where the program's literal
/// (and, for a nested slot, the literal object around it) is copied once.
#[test]
fn fold_constructor_growing_nested_and_chained_slots_copies_nothing_6549() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"score\":{i}}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    for (filter, expected) in [
        (
            "reduce .[] as $r ({a: {b: []}}; {a: {b: (.a.b + [$r.score])}})",
            &[(Kind::ArrayMakeMut, 1), (Kind::ObjectMakeMut, 1)][..],
        ),
        (
            "reduce .[] as $r ({a: []}; {a: (.a + [$r.score] + [0])})",
            &[(Kind::ArrayMakeMut, 1)][..],
        ),
        (
            "reduce .[] as $r ({a: [], n: 0}; {a: (.a + [$r.score]), n: (.a | length)})",
            &[(Kind::ArrayMakeMut, 1)][..],
        ),
        (
            "reduce .[] as $r ({g: {l: [], n: 0}}; {g: {l: (.g.l + [$r.score]), n: (.g.n + 1)}})",
            &[(Kind::ArrayMakeMut, 1), (Kind::ObjectMakeMut, 1)][..],
        ),
    ] {
        assert_forced(&json, filter, expected);
    }
}

/// #5273: one field that grows -- an array, an object or a string -- is extended where it
/// is: the step takes the old value out of its slot for the `+`, so 1,000 steps force no
/// copy of it (before, each step copied the whole value, so the loop was quadratic).
#[test]
fn fold_growing_one_slot_copies_nothing_5273() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"score\":{i}}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    for filter in [
        "reduce .[] as $r ({}; .a |= (. // []) + [$r.score])",
        "reduce .[] as $r ({}; .a = .a + [$r.score])",
        "reduce .[] as $r ({}; .a = (.a // []) + [$r.score])",
        "reduce .[] as $r ({}; .a += [$r.score])",
        "reduce .[] as $r ({}; .a |= . + [$r.score])",
        "reduce .[] as $r ({}; .a += {($r.name): $r.score})",
        "reduce .[] as $r ({}; .a |= (. // {}) + {($r.name): $r.score})",
        "reduce .[] as $r ({}; .a += $r.name)",
        "reduce .[] as $r ([[]]; .[0] = .[0] + [$r.score])",
    ] {
        assert_forced(&json, filter, &[]);
    }
    // A longer path grows its slot too: the one copy is step one's, where the accumulator
    // is still the program's own literal, not one per step.
    for filter in [
        "reduce .[] as $r ({g:{}}; .g.l |= (. // []) + [$r.score])",
        "reduce .[] as $r ({g:{}}; .g.l += [$r.score])",
    ] {
        assert_forced(&json, filter, &[(Kind::ObjectMakeMut, 1)]);
    }
    assert_forced(
        &json,
        "reduce .[] as $r ({g:{l:[]}}; .g.l = .g.l + [$r.score])",
        &[(Kind::ObjectMakeMut, 1), (Kind::ArrayMakeMut, 1)],
    );
}

/// #5256: a target that stays dynamic runs on the path-mode interpreter, whose
/// writes wait for the paths to finish, so a fold's accumulator is written in
/// place there too: 1,000 steps force one copy (step one, where the accumulator is
/// still the program's own `{}` literal), not one per step. `getpath` and a
/// conditional target are not paths the streaming walkers take.
///
/// The control is a `label` in the paths, which has an effect of its own: the
/// writes are not held, so they run while the paths still hold the document and
/// copy it every step -- as jq's own does, which is quadratic on it too.
#[test]
fn interpreter_fold_assign_copies_once_5256() {
    let body: Vec<String> = (0..1000)
        .map(|i| format!("{{\"name\":\"u{i}\",\"score\":{i}}}"))
        .collect();
    let json = format!("[{}]", body.join(",")).into_bytes();
    let once = &[(Kind::ObjectMakeMut, 1)];
    for filter in [
        "reduce .[] as $r ({}; getpath([$r.name]) = $r.score)",
        "reduce .[] as $r ({}; getpath([$r.name]) |= (. // 0) + 1)",
        "reduce .[] as $r ({}; getpath([$r.name]) += $r.score)",
        "reduce .[] as $r ({}; (if true then .[$r.name] else empty end) = $r.score)",
        "[foreach .[] as $r ({}; getpath([$r.name]) = $r.score; length)] | length",
    ] {
        assert_forced(&json, filter, once);
    }
    // #5263: a key that calls a parameterless `def` is as pure as the `def`'s body.
    assert_forced(
        &json,
        "def f: ascii_downcase; reduce .[] as $r ({}; .[$r.name | f] = $r.score)",
        once,
    );
    assert_forced(
        &json,
        "def f: length; reduce .[] as $r ([]; .[f] = $r.score)",
        &[(Kind::ArrayMakeMut, 1)],
    );
    assert_forced(
        &json,
        "reduce .[] as $r ({}; .[$r.name | label $o | .] = $r.score)",
        &[(Kind::ObjectMakeMut, 1000)],
    );
    // A chain of `def`s deeper than a recursion guard by count would allow is still pure.
    assert_forced(
        &json,
        "def a: ascii_downcase; def b: a; def c: b; def d: c; def e: d; def g: e; \
             reduce .[] as $r ({}; .[$r.name | g] = $r.score)",
        once,
    );
    // A recursive `def` is never pure: its writes are not held back. That is the shipped
    // evaluators' rule; the call machine, which runs such a program by default since #8315,
    // copies the object once.
    let machine_off = crate::jq::path_mode::machine_off_here();
    assert_forced(
        &json,
        "def f: if type == \"string\" then . else f end; reduce .[] as $r ({}; .[$r.name | f] = $r.score)",
        &[(Kind::ObjectMakeMut, 1000)],
    );
    drop(machine_off);
    assert_forced(
        &json,
        "def f: if type == \"string\" then . else f end; reduce .[] as $r ({}; .[$r.name | f] = $r.score)",
        once,
    );
}

/// #5256: the writes are held back for at most `WRITE_LOOKAHEAD` (4,096) paths.
/// Fewer, and a fold step copies nothing; more, and the writes start as the
/// paths come, copying the document once per step as they did before.
#[test]
fn interpreter_write_lookahead_is_bounded_5256() {
    assert_forced(
        b"null",
        "reduce range(3) as $i ([range(100)]; (if true then .[] else empty end) = $i)",
        &[],
    );
    assert_forced(
        b"null",
        "reduce range(3) as $i ([range(5000)]; (if true then .[] else empty end) = $i)",
        &[(Kind::ArrayMakeMut, 3)],
    );
}

/// #3439: `range/3`'s generic loop appends to its accumulator in place
/// once its consumer lets go of each value -- the run forces exactly one
/// `make_mut` copy (step one, where the caller still holds the `from`
/// operand it cloned), never one per step. The per-step `array unwrap`
/// is `arith_add` consuming its *right* operand, a clone of the
/// one-element `step` that the loop still holds: it costs the length of
/// `step`, not of the accumulator. Pins the attribution the issue got wrong:
/// the quadratic cost of `first(range([]; {}; [1]) | select(length ==
/// N))` was the re-index bridge serializing each emitted array, not a
/// second reference forcing a `make_mut` copy. The retaining consumer is
/// the control: it holds every value, so every step copies -- as jq's
/// does, and no loop can avoid.
#[test]
fn range_3_generic_loop_appends_in_place_3439() {
    assert_forced(
        b"null",
        "first(range([]; {}; [1]) | select(length == 300))",
        &[(Kind::ArrayMakeMut, 1), (Kind::ArrayUnwrap, 300)],
    );
    assert_forced(
        b"null",
        "[limit(300; range([]; {}; [1]) | length)] | length",
        &[(Kind::ArrayMakeMut, 1), (Kind::ArrayUnwrap, 299)],
    );
    // `last(f)` no longer retains every value (#5377): it is jq's `reduce`, which holds only
    // the latest. Since #5516 its state *is* that value, the generator's own array, as jq's
    // `$x` is, so `range`'s next `. + [1]` copies it once a step, as jq's does. That copy
    // replaced a rebuild of the whole value from a literal every step, which cost more
    // (`last(limit(10000; range([]; {}; [1])))`: 19.0 s to 4.5 s, M4 Pro, release).
    assert_forced(
        b"null",
        "last(limit(300; range([]; {}; [1]))) | length",
        &[(Kind::ArrayMakeMut, 299), (Kind::ArrayUnwrap, 299)],
    );
    assert_forced(
        b"null",
        "[limit(300; range([]; {}; [1]))] | last | length",
        &[(Kind::ArrayMakeMut, 299), (Kind::ArrayUnwrap, 299)],
    );
}

/// The eager single-path route owns its document outright: nothing is
/// shared, so nothing is ever copied on write.
fn strs(n: i64) -> Vec<u8> {
    let body: Vec<String> = (0..n).map(|i| format!("\"s{i}\"")).collect();
    format!("[{}]", body.join(",")).into_bytes()
}

/// #3191: only a bind promotes a string, and a fold's loop variable is
/// not an `as` bind with a node behind it, so the accumulator stays
/// inline and appends in place -- a string-building fold forces no
/// copy, in either operand order (`$s + .` builds a fresh string per
/// step, as jq's `jv_string_concat` does, but that is a construction,
/// not a forced copy-on-write).
#[test]
fn string_fold_accumulator_appends_in_place_3191() {
    assert_forced(&strs(1000), r#"reduce .[] as $s (""; . + $s)"#, &[]);
    assert_forced(&strs(1000), r#"reduce .[] as $s (""; $s + .)"#, &[]);
}

/// #3191: a bound string is shared with every placement of its node,
/// so reading both copies nothing. A write through a placement while
/// the bind still holds it copies the *array* it sits in (the
/// container's own copy-on-write) and never the promoted string: `+`
/// builds a fresh string rather than writing through the shared one,
/// so `$x` keeps the original, as jq's does.
/// `std` only: without a `thread_local!` the embed table is a no-op
/// stub, so nothing is ever shared and there is no copy to audit.
#[test]
#[cfg(feature = "std")]
fn write_through_a_bound_string_never_copies_the_string_3191() {
    assert_forced(br#"{"k":"abc"}"#, ".k as $x | .k | [., $x]", &[]);
    assert_forced(br#""abc""#, ". as $x | [.] | [.[0], $x]", &[]);
    assert_forced(
        br#""abc""#,
        r#". as $x | [.] | .[0] += "d" | [., $x]"#,
        &[(Kind::ArrayMakeMut, 1)],
    );
}

/// #3191: promotion is gated on the program reading a variable in path
/// position at all (`AnchorScope`), since nothing else can ask a
/// scalar's identity -- so a bound string placed in the output of a
/// program that never does stays inline: no `Rc` box per element.
#[test]
#[cfg(feature = "std")]
fn a_bind_nothing_asks_about_stays_inline_3191() {
    fn embedded(filter: &str) -> Vec<bool> {
        let json = br#"["a","b","c"]"#;
        let index = JsonIndex::build(json);
        let expr = parse(filter).unwrap();
        let QueryResult::Owned(OwnedValue::Array(items)) =
            eval::<Vec<u64>, JqSemantics>(&expr, index.root(json))
        else {
            unreachable!() // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- every filter below builds an array (#3191)"
        };
        items
            .iter()
            .map(|item| match item {
                OwnedValue::Object(map) => match map.get("k") {
                    Some(OwnedValue::String(s)) => s.is_shared(),
                    _ => unreachable!(), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- each element is built as {k: <string>} (#3191)"
                },
                _ => unreachable!(), // patchcov: coverage tolerate-line reason="unreachable in a passing suite by design -- each element is built as {k: <string>} (#3191)"
            })
            .collect()
    }
    assert_eq!(embedded("[.[] as $s | {k: $s}]"), [false; 3]);
    // The promoted half -- the same bind in a program that reads `$s`
    // in path position -- is `test_scalar_bind_keeps_node_identity_3191`.
}

#[test]
fn eager_single_path_write_copies_nothing() {
    assert_forced(&ints(1000), ".[0] = 0", &[]);
    assert_forced(&objs(1000), ".[0].a = 1", &[]);
}

/// The streaming route keeps the pristine document beside the written
/// one. Before #2999 that was a deep copy of all 1,000 elements up front;
/// now the clone is a refcount bump and the first write copies the one
/// `Vec` of element handles, once. The second path writes into a
/// document that is already unique.
#[test]
fn streaming_multi_path_write_copies_the_spine_once() {
    assert_forced(&ints(1000), ".[(0,1)] = 0", &[(Kind::ArrayMakeMut, 1)]);
    // The attribution pin: `#[track_caller]` must reach through the
    // wrapper and the accessor to the write site in *this* file, or the
    // audit collapses to one useless `value.rs` row.
    let json = ints(10);
    let index = JsonIndex::build(&json);
    let cursor = index.root(&json);
    let expr = parse(".[(0,1)] = 0").unwrap();
    let ((), recorded) = share_stats::measure(|| {
        drop(eval_full::<Vec<u64>, JqSemantics>(&expr, cursor));
    });
    assert!(!recorded.is_empty(), "{recorded:?}");
    for (site, _) in &recorded {
        assert!(
            site.file.ends_with("src/jq/eval.rs"),
            "forced copy attributed to {}:{} rather than the write site in eval.rs",
            site.file,
            site.line
        );
    }
}

/// Nested: the array copy is 1,000 *handles* (a refcount bump each), and
/// only the two objects actually written are copied -- never the other
/// 998.
#[test]
fn streaming_nested_write_copies_the_array_of_handles_and_the_written_objects() {
    assert_forced(
        &objs(1000),
        ".[(0,1)].a = 1",
        &[(Kind::ArrayMakeMut, 1), (Kind::ObjectMakeMut, 2)],
    );
}

/// A multi-output right side forks one document per output, each written
/// through the streaming route (#3448): the target is resolved against an
/// untouched pristine copy per output, so every output copies the spine
/// once on its first write -- N outputs cost N spine copies, not N deep
/// copies. (The eager fork this replaced let the last output take the
/// pristine document by move, N - 1; a right side pulled lazily cannot
/// know an output is the last.)
#[test]
fn rhs_fork_copies_the_spine_once_per_output() {
    assert_forced(&ints(1000), ".[(0,1)] = (1,2)", &[(Kind::ArrayMakeMut, 2)]);
    assert_forced(
        &ints(1000),
        ".[(0,1)] = (1,2,3)",
        &[(Kind::ArrayMakeMut, 3)],
    );
}

/// `|=` and `del` over the same multi-path shape.
#[test]
fn update_and_delete_multi_path_shapes() {
    assert_forced(&ints(1000), ".[(0,1)] |= 0", &[(Kind::ArrayMakeMut, 1)]);
}

/// A computed-key `del` copies nothing: its key only computes a value, so the
/// target is static and stays on the shipped walker (#5243; from #5223 it
/// ran on the path-mode interpreter, which copied the array twice).
#[test]
fn computed_key_delete_copies_nothing() {
    assert_forced(&ints(1000), "del(.[(0,1)])", &[]);
}

/// Reads share and never copy: binding the document to a variable and
/// reading it back through the binding is free.
#[test]
fn reads_through_a_binding_copy_nothing() {
    assert_forced(&objs(1000), ". as $d | [$d[0], $d[1], ($d | length)]", &[]);
}
