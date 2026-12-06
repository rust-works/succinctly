//! #8450: a NaN-holding path key -- a slice descriptor (#8436) or an array key (#8412) -- that
//! reaches the program through a destructuring pattern lost its identity on the plain `-n` route,
//! so `del` and `|= empty` grouped `.[$s]` and `.[$t][0]` as two runs where jq groups them as one
//! (`[2]` where jq answers it, `[]` here). Two splices rebuilt the destructured container from
//! literals, a fresh allocation jq never makes: the value route's #5539 gate skipped every operand
//! of an assignment, its target included, and the owned identity pipe substituted every binding of
//! a pattern by value. Both now splice the bound storage, as a bare `as $t` does. A fold's loop
//! variable read by a key of a write's target (`.[$t]`, `.[$r.n]`) had the same gap (its #3896 gate
//! skipped an assignment without an `==`), and is shared there now too.
//!
//! Every row runs through `i8310::check`: on the call machine, with every document read through its
//! index (a row with an input), on the plain CLI route and on the shipped evaluators; the rows with
//! the `([1] | .[(null|.):2] = []) as $qq |` prefix take path mode. Every expected answer was
//! captured from `/usr/bin/jq` (1.7.1, macOS arm64), but those of the rows jq aborts on.

use anyhow::Result;

use super::i8310::check;

/// The issue's rows, every pattern shape on every route, and the shapes around them.
#[test]
#[allow(clippy::literal_string_with_formatting_args)] // jq object patterns read like format arguments
fn a_destructured_nan_key_keeps_its_handle_8450() -> Result<()> {
    check(&[
        // The issue's rows.
        ("{\"start\":nan,\"end\":1} as $s | [$s] as [$t] | [[1],2] | try ((.[$t], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [$s] as [$t] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | {a:$s} as {a:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | [$s] as [$t] | [[1],2] | try ((.[$t][0], .[$s]) |= empty) catch .", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1},\"a\":[[1],2]} | .s as $s | [.s] as [$t] | .a | try del(.[$s], .[$t][0]) catch .", "", "[2]\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] | [[1],2] | try del(.[$s], .[$t][0]) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        // `==` kept identity before too; a key in `path` did not.
        ("[nan] as $s | [$s] as [$t] | $s == $t", "", "true\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] | [$t == .s, $s == $t, path(.[$s]?)]", "", "[true,true]\n", "", 0),
        // An array pattern, an object pattern, a nested one, `?//` alternatives, two names.
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | {a:.s} as {a:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [[.s]] as [[$t]] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [[.s]] as [[$t]] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [[.s]] as [[$t]] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] ?// $t | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] ?// $t | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] ?// $t | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | {a:.s} as [$t] ?// {a:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | {a:.s} as [$t] ?// {a:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | {a:.s} as [$t] ?// {a:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | . as {s:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | . as {s:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | . as {s:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s, 1] as [$t, $u] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s, 1] as [$t, $u] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s, 1] as [$t, $u] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "[2]\n", "", 0),
        // From standard input.
        (".s.start = nan | .s as $s | [.s] as [$t] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "{\"s\":{\"start\":0,\"end\":1}}", "[2]\n", "", 0),
        (".s.start = nan | .s as $s | {a:.s} as {a:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "{\"s\":{\"start\":0,\"end\":1}}", "[2]\n", "", 0),
        (".s.start = nan | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "{\"s\":{\"start\":0,\"end\":1}}", "[2]\n", "", 0),
        (".s.start = nan | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "{\"s\":{\"start\":0,\"end\":1}}", "[2]\n", "", 0),
        (".s.start = nan | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "{\"s\":{\"start\":0,\"end\":1}}", "[2]\n", "", 0),
        (".s.start = nan | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "{\"s\":{\"start\":0,\"end\":1}}", "[2]\n", "", 0),
        // In path mode.
        ("([1] | .[(null|.):2] = []) as $qq | {\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "[2]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"s\":{\"start\":nan,\"end\":1}} | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "[2]\n", "", 0),
        // Folds bind patterns too.
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] (null; [[1],2] | try del(.[$s], .[$t][0]) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | foreach ([$s],[$s]) as [$t] (0; . + 1; [[1],2] | try del(.[$s], .[$t][0]) catch .)", "", "[2]
[2]\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | {a:.s} as {a:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [[.s]] as [[$t]] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [[.s]] as [[$t]] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [[.s]] as [[$t]] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] ?// $t | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] ?// $t | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s] as [$t] ?// $t | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | {a:.s} as [$t] ?// {a:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | {a:.s} as [$t] ?// {a:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | {a:.s} as [$t] ?// {a:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | . as {s:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | . as {s:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | . as {s:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s, 1] as [$t, $u] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s, 1] as [$t, $u] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"s\":[nan]} | .s as $s | [.s, 1] as [$t, $u] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        (".s[0] = nan | .s as $s | [.s] as [$t] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "{\"s\":[0]}", "\"Cannot delete array element of array\"\n", "", 0),
        (".s[0] = nan | .s as $s | {a:.s} as {a:$t} | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "{\"s\":[0]}", "\"Cannot delete array element of array\"\n", "", 0),
        (".s[0] = nan | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "{\"s\":[0]}", "\"Cannot delete array element of array\"\n", "", 0),
        (".s[0] = nan | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "{\"s\":[0]}", "\"Cannot delete array element of array\"\n", "", 0),
        (".s[0] = nan | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "{\"s\":[0]}", "\"Cannot delete array element of array\"\n", "", 0),
        (".s[0] = nan | .s as $s | {a:.s} as {a:$t} | [[1],2] | try ((.[$t], .[$s][0]) |= empty) catch .", "{\"s\":[0]}", "\"Cannot delete array element of array\"\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"s\":[nan]} | .s as $s | [.s] as [$t] | [[1],2] | try (del(.[$s], .[$t][0])) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"s\":[nan]} | .s as $s | [.s] as [$t] | [[1],2] | try ((.[$s], .[$t][0]) |= empty) catch .", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("[nan] as $s | reduce [$s] as [$t] (null; [[1],2] | try del(.[$s], .[$t][0]) catch .)", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("[nan] as $s | foreach ([$s],[$s]) as [$t] (0; . + 1; [[1],2] | try del(.[$s], .[$t][0]) catch .)", "", "\"Cannot delete array element of array\"\n\"Cannot delete array element of array\"\n", "", 0),
        // A fold's loop variable as a key of a write's target: `|=`, `=`, `+=`, every pattern shape.
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [foreach [$s] as [$t] ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)]", "", "[[2]]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {a:$s} as {a:$t} ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as {a:$t} ?// [$t] ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce $s as $t ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s][] as $t ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce ([$s],[$s]) as [$t] ([[1],2,[3]]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[[3]]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$t][0], .[$s]) |= empty) catch .)", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$s], .[$t][0]) = 5) catch .)", "", "\"A slice of an array can only be assigned another array\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$t], .[$s]) = [9]) catch .)", "", "[9,2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] ([[1],2]; try (.[$t] += [3]) catch .)", "", "[[1],3,2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$s], .[$t]) |= . + [7]) catch .)", "", "[[1],7,7,2]\n", "", 0),
        ("[nan] as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("[nan] as $s | reduce $s as $t ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("[nan] as $s | [foreach {a:$s} as {a:$t} ([[1],2]; try ((.[$t], .[$s][0]) |= empty) catch .)]", "", "[\"Cannot delete array element of array\"]\n", "", 0),
        ("([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        (".s.start = nan | .s as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "{\"s\":{\"end\":1}}", "[2]\n", "", 0),
        (".s.start = nan | .s as $s | [foreach $s as $t ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)]", "{\"s\":{\"end\":1}}", "[[2]]\n", "", 0),
        (".s.start = nan | .s as $s | reduce {a:$s} as {a:$t} ([[1],2]; try ((.[$t], .[$s][0]) |= empty) catch .)", "{\"s\":{\"end\":1}}", "[2]\n", "", 0),
        (".s[0] = nan | .s as $s | reduce [$s] as [$t] ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "{\"s\":[0]}", "\"Cannot delete array element of array\"\n", "", 0),
        // jq 1.7.1 aborts in the first alternative; here the refusal is an error `?//` catches, so the
        // alternative binding `$t` to `[$s]` runs and raises (the jq limitations page, #8450).
        ("{\"start\":nan,\"end\":1} as $s | try ([$s] as [$t] ?// $t | [[1],2] | (.[$t][0], .[$s]) |= empty) catch .", "", "\"Cannot update field at array index of array\"\n", "", 0),
        // A key that reads the loop variable through a field or an index (`.[$r.n]`, `.[$r[0]]`),
        // directly or rebound. `reduce [{n:$s}] as $r` binds `$r` to the whole array, so jq raises.
        ("{\"start\":nan,\"end\":1} as $s | reduce [{n:$s}] as $r ([[1],2]; try ((.[$s], .[$r.n][0]) |= empty) catch .)", "", "\"Cannot index array with string \\\"n\\\"\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [{n:$s}] as $r ([[1],2]; try ((.[$r.n][0], .[$s]) |= empty) catch .)", "", "\"Cannot index array with string \\\"n\\\"\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ((.[$s], .[$r.n][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ((.[$r.n][0], .[$s]) |= empty) catch .)", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r ([[1],2]; try ((.[$s], .[$r.n][0]) |= empty) catch .)]", "", "[[2]]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as $r ([[1],2]; try ((.[$s], .[$r[0]][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        ("{\"start\":nan,\"end\":1} as $s | reduce [$s] as $r ([[1],2]; try ((.[$r[0]][0], .[$s]) |= empty) catch .)", "", "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ((.[$r.n], .[$r.n][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try del(.[$s], .[$r.n][0]) catch .)", "", "[2]\n", "", 0),
        ("[nan] as $s | reduce {n:$s} as $r ([[1],2]; try ((.[$s], .[$r.n][0]) |= empty) catch .)", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("[nan] as $s | reduce [$s] as $r ([[1],2]; try ((.[$s], .[$r[0]][0]) |= empty) catch .)", "", "\"Cannot delete array element of array\"\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ((.[$s], .[$r | .n][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as {n:$t} ([[1],2]; try ((.[$s], .[$t][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:{m:$s}} as $r ([[1],2]; try ((.[$s], .[$r.n.m][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ((.[$s], .[$r[\"n\"]][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | {n:$s} as $r | [[1],2] | try ((.[$s], .[$r.n][0]) |= empty) catch .", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try (del(.[$s], .[$r.n][0])) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try (.[$r.n] = [9]) catch .)", "", "[9,2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try (.[$r.n] += [3]) catch .)", "", "[[1],3,2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce ({n:$s},{n:$s}) as $r ([[1],2,[3]]; try ((.[$s], .[$r.n][0]) |= empty) catch .)", "", "[[3]]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r (null; [[1],2] | try ((.[$s], .[$r.n][0]) |= empty) catch .)", "", "[2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r (0; 1; [[1],2] | try ((.[$s], .[$r.n][0]) |= empty) catch .)]", "", "[[2]]\n", "", 0),
        // A name read in an assignment's target is a key (one stored by it keeps the literal: the jq limitations page, #5539).
        ("{\"start\":nan,\"end\":1} as $s | [$s] as [$t] | [[1],2] | try (.[$t] = [9]) catch .", "", "[9,2]\n", "", 0),
        ("{\"start\":nan,\"end\":1} as $s | [$s] as [$t] | [[1],2] | try (.[$t] |= map(. + [0])) catch .", "", "[[1,0],2]\n", "", 0),
        // Two descriptors built apart stay two runs.
        ("{\"start\":nan,\"end\":1} as $s | [{\"start\":nan,\"end\":1}] as [$t] | [[1],2] | try del(.[$s], .[$t][0]) catch .", "", "[]\n", "", 0),
        ("[nan] as $s | [[nan]] as [$t] | [[1],2] | try del(.[$s], .[$t][0]) catch .", "", "\"Cannot update field at array index of array\"\n", "", 0),
    ])
}
