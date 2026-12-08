//! #8473: a fold's loop variable rebound before a write target's key (`$r.n as $n`, `$r as {n:$n}`,
//! `$r as $q`, chained rebinds, array destructuring, `?//`, nested folds, `foreach` extract) lost
//! its NaN key handle on the plain route, so `(.[$s], .[$n][0]) |= empty` grouped the paths as two
//! runs (`[]` here where jq 1.7.1 answers `[2]`), and the reverse order printed `[]` instead of
//! #8385's refusal.
//!
//! `loop_var_can_be_compared` now tracks names rebound from the fold's loop variables across inner
//! binders (`as`, destructuring patterns, nested `reduce`/`foreach`, `def` `$`-param shadowing) and
//! counts an `|=` update (or `del`, or a nested index read inside a target key) whose target key
//! reads a rebound name, while keeping plain `=`/`+=`/`//=` target keys on rebound names
//! (`$r.name as $n | .[$n] = 1`, `$r as {name: $n} | .[$n] = 1`) unshared.
//!
//! Every row runs through `i8310::check`: on the call machine, with every document read through its
//! index (a row with an input), on the plain CLI route and on the shipped evaluators. Every
//! expected answer was captured from `/usr/bin/jq` (1.7.1, macOS arm64), except the rows where jq
//! aborts (exit 134), which take #8385's refusal here.

use anyhow::Result;

use super::i8310::check;

#[test]
#[allow(clippy::literal_string_with_formatting_args)] // jq object patterns read like format arguments
fn fold_rebound_nan_key_keeps_its_handle_8473() -> Result<()> {
    check(&[
        // The issue's six rows on the plain route (and machine/shipped).
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as $q | (.[$s], .[$q.n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)]",
            "",
            "[[2]]\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        // jq 1.7.1 aborts (exit 134); #8385's refusal here.
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$n][0], .[$s]) |= empty) catch .)",
            "",
            "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n",
            "",
            0,
        ),
        // Reverse-order refusals across destructuring, whole-var alias, and `foreach`.
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$n][0], .[$s]) |= empty) catch .)",
            "",
            "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as $q | (.[$q.n][0], .[$s]) |= empty) catch .)",
            "",
            "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$n][0], .[$s]) |= empty) catch .)]",
            "",
            "[\"delpaths: a path ends at a key that a longer path sorted before it continues past\"]\n",
            "",
            0,
        ),
        // With the literal-bound prefix (keeps the plain route, #8475).
        (
            "([1] | .[null:2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "([1] | .[null:2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "([1] | .[null:2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as $q | (.[$s], .[$q.n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "([1] | .[null:2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)]",
            "",
            "[[2]]\n",
            "",
            0,
        ),
        (
            "([1] | .[null:2] = []) as $qq | [nan] as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        (
            "([1] | .[null:2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$n][0], .[$s]) |= empty) catch .)",
            "",
            "\"delpaths: a path ends at a key that a longer path sorted before it continues past\"\n",
            "",
            0,
        ),
        // With the path-mode prefix (#8475).
        (
            "([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "([1] | .[(null|.):2] = []) as $qq | {\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as $q | (.[$s], .[$q.n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        // Array NaN key across other rebind forms.
        (
            "[nan] as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce {n:$s} as $r ([[1],2]; try ($r as $q | (.[$s], .[$q.n][0]) |= empty) catch .)",
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce [$s] as $r ([[1],2]; try ($r as [$n] | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
        (
            "[nan] as $s | [foreach {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)]",
            "",
            "[\"Cannot delete array element of array\"]\n",
            "",
            0,
        ),
        // Chained rebinds, array destructuring, `?//`, shadowing, `foreach` extract, nested folds,
        // in-target rebind, nested `|=` / `del` in RHS, and nested index read inside `=` key.
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as $a | $a.n as $b | (.[$s], .[$b][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {a:{n:$s}} as $r ([[1],2]; try ($r as {a:$a} | $a as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce [$s] as $r ([[1],2]; try ($r as [$n] | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r as [$n] ?// {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $r | (.[$s], .[$r][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | 1 as $r | (.[$s], .[$n][0]) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try (1 as $r | (.[$s], .[$r][0]) |= empty) catch .)",
            "",
            "\"Cannot index number with number\"\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r (0; 1; [[1],2] | try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)]",
            "",
            "[[2]]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r (0; 1; [[1],2] | try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)]",
            "",
            "[[2]]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | [foreach {n:$s} as $r (0; 1; [[1],2] | try ($r as $q | (.[$s], .[$q.n][0]) |= empty) catch .)]",
            "",
            "[[2]]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {tags:[$s]} as $r ([[1],2]; try (reduce $r.tags[] as $t (.; (.[$s], .[$t][0]) |= empty)) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ([[1],2]; try ((.[$s], ($r.n as $n | .[$n][0])) |= empty) catch .)",
            "",
            "[2]\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ({a:[[1],2]}; try ($r as $q | .a |= ((.[$s], .[$q.n][0]) |= empty)) catch .)",
            "",
            "{\"a\":[2]}\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ({a:[[1],2]}; try ($r as $q | .a = ([[1],2] | del(.[$s], .[$q.n][0]))) catch .)",
            "",
            "{\"a\":[2]}\n",
            "",
            0,
        ),
        (
            "{\"start\":nan,\"end\":1} as $s | reduce {n:$s} as $r ({a:[[1],2]}; try ($r as $q | .a = ([[1],2] | delpaths([[$s], [$q.n, 0]]))) catch .)",
            "",
            "{\"a\":[2]}\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce {n:[$s]} as $r ([$s]; try ($r.n as $n | .[.[$n][0]] = 9) catch .)",
            "",
            "[9]\n",
            "",
            0,
        ),
        // Direct `$r` and rebound `$n` inside target binder sources, computed pattern keys, and
        // computed slice bounds.
        (
            "[nan] as $s | reduce [$s] as $r ([$s]; try ((.[$r][0] as $i | .[$i]) = 9) catch .)",
            "",
            "[9]\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce {n:[$s]} as $r ([$s]; try ($r.n as $n | (.[$n][0] as $i | .[$i]) = 9) catch .)",
            "",
            "[9]\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce [$s] as $r ([10,20]; try (({a:0,b:1} as {([\"a\",\"b\"][([$s] | .[$r][0]) // 1]): $i} | .[$i]) = 9) catch .)",
            "",
            "\"Invalid path expression near attempt to access element \\\"a\\\" of {\\\"a\\\":0,\\\"b\\\":1}\"\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce {n:[$s]} as $r ([10,20]; try ($r.n as $n | ({a:0,b:1} as {([\"a\",\"b\"][([$s] | .[$n][0]) // 1]): $i} | .[$i]) = 9) catch .)",
            "",
            "\"Invalid path expression near attempt to access element \\\"a\\\" of {\\\"a\\\":0,\\\"b\\\":1}\"\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce {n:[$s]} as $r ([1, $s]; try ($r.n as $n | .[0:.[$n][0]] = [9]) catch .)",
            "",
            "[9,[null]]\n",
            "",
            0,
        ),
        (
            "[nan] as $s | reduce {n:[$s]} as $r ([1, $s]; try ($r.n as $n | .[.[$n][0]:2] = [9]) catch .)",
            "",
            "[1,9]\n",
            "",
            0,
        ),
        // From standard input.
        (
            ".s.start = nan | .s as $s | reduce {n:$s} as $r ([[1],2]; try ($r.n as $n | (.[$s], .[$n][0]) |= empty) catch .)",
            "{\"s\":{\"end\":1}}",
            "[2]\n",
            "",
            0,
        ),
        (
            ".s.start = nan | .s as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "{\"s\":{\"end\":1}}",
            "[2]\n",
            "",
            0,
        ),
        (
            ".s.start = nan | .s as $s | reduce {n:$s} as $r ([[1],2]; try ($r as $q | (.[$s], .[$q.n][0]) |= empty) catch .)",
            "{\"s\":{\"end\":1}}",
            "[2]\n",
            "",
            0,
        ),
        (
            ".s[0] = nan | .s as $s | reduce {n:$s} as $r ([[1],2]; try ($r as {n:$n} | (.[$s], .[$n][0]) |= empty) catch .)",
            "{\"s\":[0]}",
            "\"Cannot delete array element of array\"\n",
            "",
            0,
        ),
    ])
}
