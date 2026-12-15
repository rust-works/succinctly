//! #7363: a `%TAG` directive that redefines the primary (`!`) or secondary (`!!`) handle resolves
//! tags written with that handle through the document's directive before typing and printing, as
//! go-yaml/yq v4.53.3 reads them. Under `%TAG !! tag:q.com,2000:`, `!!str 2` is
//! `!<tag:q.com,2000:str> 2` (so `.b + 1` is `3` and `.b | tag` / `.b | type` answer
//! `tag:q.com,2000:str`); under `%TAG ! tag:yaml.org,2002:`, `!str 2` and `!int "2"` resolve to
//! core `!!str` and `!!int`. Directives reset at the next document boundary, and bare `!`
//! (non-specific) and verbatim `!<...>` tags stay untouched.
//!
//! Every row is `(document, args, stdout)` captured live from yq v4.53.3 (with `--eval-all`
//! corresponding to yq's `ea`).

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str)] = &[
    // Secondary handle `%TAG !! tag:q.com,2000:` — issue #7363's motivating case.
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &["."], "b: !<tag:q.com,2000:str> 2\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &["-P", "."], "b: !<tag:q.com,2000:str> 2\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &["-o=json", "-I0", "."], "{\"b\":2}\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &[".b"], "2\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &["[.b]"], "- !<tag:q.com,2000:str> 2\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &[".b + 1"], "3\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &["-o=json", "-I0", ".b + 1"], "3\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &[".b | tag"], "tag:q.com,2000:str\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &[".b | type"], "tag:q.com,2000:str\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &[".b | kind"], "scalar\n"),
    ("%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n", &["-o=props", "."], "b = 2\n"),

    // Secondary handle across all core-like names, unknown `!!foo`, collections, and empty scalar.
    (
        "%TAG !! tag:q.com,2000:\n---\ns: !!str 2\nb: !!bool yes\nn: !!null x\nf: !!float 1\nu: !!foo 1\nq: !!seq [1]\nm: !!map {k: 1}\ne: !!str\n",
        &["-o=json", "-I0", "."],
        "{\"s\":2,\"b\":\"yes\",\"n\":\"x\",\"f\":1,\"u\":1,\"q\":[1],\"m\":{\"k\":1},\"e\":\"\"}\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\ns: !!str 2\nb: !!bool yes\nn: !!null x\nf: !!float 1\nu: !!foo 1\nq: !!seq [1]\nm: !!map {k: 1}\ne: !!str\n",
        &["-o=json", "-I0", "[.s, .b, .n, .f, .u, .q, .m, .e] | map(tag)"],
        "[\"tag:q.com,2000:str\",\"tag:q.com,2000:bool\",\"tag:q.com,2000:null\",\"tag:q.com,2000:float\",\"tag:q.com,2000:foo\",\"tag:q.com,2000:seq\",\"tag:q.com,2000:map\",\"tag:q.com,2000:str\"]\n",
    ),
    ("%TAG !! tag:q.com,2000:\n---\na: !!foo 1\n", &[".a + 1"], "2\n"),

    // Plain untagged scalars, bare `!`, local `!local`, and verbatim core tags stay unaffected.
    (
        "%TAG !! tag:q.com,2000:\n---\na: 2\nb: \"hi\"\nc: true\nd: null\ne: ! 2\nf: ! \"2\"\ng: !\nh: !local 2\ni: !<tag:yaml.org,2002:str> 2\n",
        &["-o=json", "-I0", "."],
        "{\"a\":2,\"b\":\"hi\",\"c\":true,\"d\":null,\"e\":2,\"f\":\"2\",\"g\":null,\"h\":2,\"i\":\"2\"}\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: 2\nb: \"hi\"\nc: true\nd: null\ne: ! 2\nf: ! \"2\"\ng: !\nh: !local 2\ni: !<tag:yaml.org,2002:str> 2\n",
        &["-o=json", "-I0", "[.a, .b, .c, .d, .e, .f, .g, .h, .i] | map(tag)"],
        "[\"!!int\",\"!!str\",\"!!bool\",\"!!null\",\"!!int\",\"!!str\",\"!!null\",\"!local\",\"!!str\"]\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: !<tag:yaml.org,2002:str> 2\nb: !!str 2\n",
        &["."],
        "a: !!str 2\nb: !<tag:q.com,2000:str> 2\n",
    ),

    // Primary handle `%TAG ! tag:p.com,2000:`.
    (
        "%TAG ! tag:p.com,2000:\n---\na: !x 2\nb: !str 2\nc: ! 2\nd: ! \"2\"\ne: !\nf: 2\ng: !!str 2\nh: !<foo> 2\ni: !<!bar> 2\n",
        &["."],
        "a: !<tag:p.com,2000:x> 2\nb: !<tag:p.com,2000:str> 2\nc: 2\nd: \"2\"\ne:\nf: 2\ng: !!str 2\nh: !<foo> 2\ni: !bar 2\n",
    ),
    (
        "%TAG ! tag:p.com,2000:\n---\na: !x 2\nb: !str 2\nc: ! 2\nd: ! \"2\"\ne: !\nf: 2\ng: !!str 2\nh: !<foo> 2\ni: !<!bar> 2\n",
        &["-o=json", "-I0", "."],
        "{\"a\":2,\"b\":2,\"c\":2,\"d\":\"2\",\"e\":null,\"f\":2,\"g\":\"2\",\"h\":2,\"i\":2}\n",
    ),
    (
        "%TAG ! tag:p.com,2000:\n---\na: !x 2\nb: !str 2\nc: ! 2\nd: ! \"2\"\ne: !\nf: 2\ng: !!str 2\nh: !<foo> 2\ni: !<!bar> 2\n",
        &["-o=json", "-I0", "[.a, .b, .c, .d, .e, .f, .g, .h, .i] | map(tag)"],
        "[\"tag:p.com,2000:x\",\"tag:p.com,2000:str\",\"!!int\",\"!!str\",\"!!null\",\"!!int\",\"!!str\",\"foo\",\"!bar\"]\n",
    ),
    ("%TAG ! tag:p.com,2000:\n---\na: !x 2\nb: !str 2\n", &[".a + 1"], "3\n"),
    ("%TAG ! tag:p.com,2000:\n---\na: !x 2\nb: !str 2\n", &[".b + 1"], "3\n"),
    ("%TAG ! tag:p.com,2000:\n---\na: !x 2\n", &["-P", "."], "a: !<tag:p.com,2000:x> 2\n"),

    // Primary handle redefined to YAML core namespace `%TAG ! tag:yaml.org,2002:`.
    (
        "%TAG ! tag:yaml.org,2002:\n---\ns: !str 2\ni: !int \"2\"\nb: !bool \"yes\"\nn: !null \"x\"\nf: !float \"1\"\nu: !foo 1\nq: !seq [1]\nm: !map {k: 1}\np: ! 2\ne: !str\n",
        &["."],
        "s: !!str 2\ni: !!int \"2\"\nb: !!bool \"yes\"\nn: !!null \"x\"\nf: !!float \"1\"\nu: !!foo 1\nq: !!seq [1]\nm: !!map {k: 1}\np: 2\ne: !!str\n",
    ),
    (
        "%TAG ! tag:yaml.org,2002:\n---\ns: !str 2\ni: !int \"2\"\nb: !bool \"yes\"\nn: !null \"x\"\nf: !float \"1\"\nu: !foo 1\nq: !seq [1]\nm: !map {k: 1}\np: ! 2\ne: !str\n",
        &["-o=json", "-I0", "."],
        "{\"s\":\"2\",\"i\":2,\"b\":true,\"n\":null,\"f\":1.0,\"u\":\"1\",\"q\":[1],\"m\":{\"k\":1},\"p\":2,\"e\":\"\"}\n",
    ),
    (
        "%TAG ! tag:yaml.org,2002:\n---\ns: !str 2\ni: !int \"2\"\nb: !bool \"yes\"\nn: !null \"x\"\nf: !float \"1\"\nu: !foo 1\nq: !seq [1]\nm: !map {k: 1}\np: ! 2\ne: !str\n",
        &["-o=json", "-I0", "[.s, .i, .b, .n, .f, .u, .q, .m, .p, .e] | map(tag)"],
        "[\"!!str\",\"!!int\",\"!!bool\",\"!!null\",\"!!float\",\"!!foo\",\"!!seq\",\"!!map\",\"!!int\",\"!!str\"]\n",
    ),
    ("%TAG ! tag:yaml.org,2002:\n---\ns: !str 2\ni: !int \"2\"\n", &["-o=json", "-I0", ".s + 1"], "\"21\"\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\ns: !str 2\ni: !int \"2\"\n", &[".s + \"a\""], "2a\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\ns: !str 2\ni: !int \"2\"\n", &[".i + 1"], "3\n"),
    (
        "%TAG ! tag:yaml.org,2002:\n---\ns: !str 2\nx: !str hi\ni: !int 5\nq: !seq [1]\nm: !map {k: 1}\n",
        &["-P", "."],
        "s: \"2\"\nx: hi\ni: 5\nq:\n  - 1\nm:\n  k: 1\n",
    ),
    ("%TAG ! tag:yaml.org,2002:st\n---\na: !r 2\n", &["."], "a: !!str 2\n"),
    ("%TAG ! tag:yaml.org,2002:st\n---\na: !r 2\n", &["-o=json", "-I0", ".a + 1"], "\"21\"\n"),
    ("%TAG ! !%21\n---\na: !str 2\n", &["."], "a: !!str 2\n"),
    ("%TAG ! !%21\n---\na: !str 2\n", &["-o=json", "-I0", "."], "{\"a\":\"2\"}\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\na: !s%74r 2\n", &["."], "a: !!str 2\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\na: !s%74r 2\n", &["-o=json", "-I0", "."], "{\"a\":\"2\"}\n"),

    // Explicit default `%TAG !! tag:yaml.org,2002:` keeps core semantics.
    (
        "%TAG !! tag:yaml.org,2002:\n---\ns: !!str 2\ni: !!int \"2\"\nu: !!foo 1\n",
        &["."],
        "s: !!str 2\ni: !!int \"2\"\nu: !!foo 1\n",
    ),
    (
        "%TAG !! tag:yaml.org,2002:\n---\ns: !!str 2\ni: !!int \"2\"\nu: !!foo 1\n",
        &["-o=json", "-I0", "."],
        "{\"s\":\"2\",\"i\":2,\"u\":\"1\"}\n",
    ),
    ("%TAG !! tag:yaml.org%2C2002:\n---\na: !!str 2\n", &["-o=json", "-I0", "."], "{\"a\":\"2\"}\n"),

    // Local-prefix redefinitions (`%TAG ! !my-`, `%TAG !! !my-`, `%TAG !! !`, `%TAG ! !!`).
    (
        "%TAG ! !my-\n---\na: !x 2\nb: !str 2\nc: ! 2\nd: !!str 2\n",
        &["."],
        "a: !my-x 2\nb: !my-str 2\nc: 2\nd: !!str 2\n",
    ),
    (
        "%TAG ! !my-\n---\na: !x 2\nb: !str 2\nc: ! 2\nd: !!str 2\n",
        &["-o=json", "-I0", "."],
        "{\"a\":2,\"b\":2,\"c\":2,\"d\":\"2\"}\n",
    ),
    (
        "%TAG ! !my-\n---\na: !x 2\nb: !str 2\nc: ! 2\nd: !!str 2\n",
        &["-o=json", "-I0", "[.a, .b, .c, .d] | map(tag)"],
        "[\"!my-x\",\"!my-str\",\"!!int\",\"!!str\"]\n",
    ),
    ("%TAG !! !my-\n---\na: !!str 2\nb: !!x 2\n", &["."], "a: !my-str 2\nb: !my-x 2\n"),
    ("%TAG !! !my-\n---\na: !!str 2\n", &[".a + 1"], "3\n"),
    ("%TAG !! !\n---\na: !!str 2\n", &["."], "a: !str 2\n"),
    ("%TAG !! !\n---\na: !!str 2\n", &[".a + 1"], "3\n"),
    ("%TAG ! !!\n---\na: !str 2\nb: !x 2\n", &["."], "a: !!str 2\nb: !!x 2\n"),
    ("%TAG ! !!\n---\na: !str 2\nb: !x 2\n", &["-o=json", "-I0", "."], "{\"a\":\"2\",\"b\":\"2\"}\n"),

    // All three handles (`!`, `!!`, and named `!e!`) in one document.
    (
        "%TAG ! tag:p.com,2000:\n%TAG !! tag:q.com,2000:\n%TAG !e! tag:e.com,2000:\n---\na: !x 1\nb: !!str 2\nc: !e!z 3\nd: !e 4\n",
        &["."],
        "a: !<tag:p.com,2000:x> 1\nb: !<tag:q.com,2000:str> 2\nc: !<tag:e.com,2000:z> 3\nd: !<tag:p.com,2000:e> 4\n",
    ),
    (
        "%TAG ! tag:p.com,2000:\n%TAG !! tag:q.com,2000:\n%TAG !e! tag:e.com,2000:\n---\na: !x 1\nb: !!str 2\nc: !e!z 3\nd: !e 4\n",
        &["-o=json", "-I0", "."],
        "{\"a\":1,\"b\":2,\"c\":3,\"d\":4}\n",
    ),

    // Multi-document directive scoping (directives reset per YAML document).
    (
        "%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["."],
        "b: !<tag:q.com,2000:str> 2\n---\nb: !!str 2\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &[".b | tag"],
        "tag:q.com,2000:str\n---\n!!str\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["-o=json", "-I0", ".b + 1"],
        "3\n\"21\"\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["--eval-all", "."],
        "b: !<tag:q.com,2000:str> 2\n---\nb: !!str 2\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["--eval-all", "-o=json", "-I0", "[.]"],
        "[{\"b\":2},{\"b\":\"2\"}]\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["--eval-all", "-o=json", "-I0", "[.b]"],
        "[2,\"2\"]\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["--eval-all", "-o=json", "-I0", "[.b + 1]"],
        "[3,\"21\"]\n",
    ),
    (
        "%TAG ! tag:p.com,2000:\n---\na: !x 2\n...\n%TAG ! tag:yaml.org,2002:\n---\na: !str 2\n...\n---\na: !str 2\n",
        &["."],
        "a: !<tag:p.com,2000:x> 2\n---\na: !!str 2\n---\na: !str 2\n",
    ),
    (
        "%TAG ! tag:p.com,2000:\n---\na: !x 2\n...\n%TAG ! tag:yaml.org,2002:\n---\na: !str 2\n...\n---\na: !str 2\n",
        &["-o=json", "-I0", "."],
        "{\"a\":2}\n{\"a\":\"2\"}\n{\"a\":2}\n",
    ),
    (
        "---\n%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["."],
        "---\nb: !<tag:q.com,2000:str> 2\n---\nb: !!str 2\n",
    ),
    (
        "---\n%TAG !! tag:q.com,2000:\n---\nb: !!str 2\n---\nb: !!str 2\n",
        &["-o=json", "-I0", ".b + 1"],
        "3\n\"21\"\n",
    ),
    ("%TAG !! tag:q.com,2000:\n---\n---\nb: !!str 2\n", &[".b | tag"], "!!null\n---\n!!str\n"),
    ("%TAG !! tag:q.com,2000:\n---\n---\nb: !!str 2\n", &["-o=json", "-I0", ".b + 1"], "1\n\"21\"\n"),

    // Mapping keys, explicit keys, flow collections, block scalars, anchors, and root/marker-line tags.
    ("%TAG !! tag:q.com,2000:\n---\n!!str 2: a\n\"3\": b\n", &["."], "!<tag:q.com,2000:str> 2: a\n\"3\": b\n"),
    ("%TAG !! tag:q.com,2000:\n---\n!!str 2: a\n\"3\": b\n", &["-o=json", "-I0", "omit([2])"], "{\"3\":\"b\"}\n"),
    ("%TAG !! tag:q.com,2000:\n---\n!!str 2: a\n\"3\": b\n", &["-o=json", "-I0", "omit([\"2\"])"], "{\"2\":\"a\",\"3\":\"b\"}\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\n!str 2: a\n!int \"3\": b\n", &["."], "!!str 2: a\n!!int \"3\": b\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\n!str 2: a\n\"3\": b\n", &["-o=json", "-I0", "omit([2])"], "{\"2\":\"a\",\"3\":\"b\"}\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\n!str 2: a\n\"3\": b\n", &["-o=json", "-I0", "omit([\"2\"])"], "{\"3\":\"b\"}\n"),
    ("%TAG ! tag:yaml.org,2002:\n---\n!str 2: a\n", &["-o=json", "-I0", "[.[] | key | tag]"], "[\"!!str\"]\n"),
    ("%TAG ! !my-\n---\n!x k: 1\n", &["-o=json", "-I0", "[.[] | key | tag]"], "[\"!my-x\"]\n"),
    (
        "%TAG !! tag:q.com,2000:\n---\n? !!str 2\n: !!str 3\nflow: {!!str 4: [!!str 5]}\nanc1: &a !!str 6\nanc2: !!str &b 7\n",
        &["-o=json", "-I0", "."],
        "{\"2\":3,\"flow\":{\"4\":[5]},\"anc1\":6,\"anc2\":7}\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\n? !!str 2\n: !!str 3\nflow: {!!str 4: [!!str 5]}\nanc1: &a !!str 6\nanc2: !!str &b 7\n",
        &["-o=json", "-I0", "[.. | tag]"],
        "[\"!!map\",\"tag:q.com,2000:str\",\"!!map\",\"!!seq\",\"tag:q.com,2000:str\",\"tag:q.com,2000:str\",\"tag:q.com,2000:str\"]\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\n!!map\na: !!str |\n  hello\n",
        &["."],
        "!<tag:q.com,2000:map>\na: !<tag:q.com,2000:str> |\n  hello\n",
    ),
    ("%TAG !! tag:q.com,2000:\n--- !!str 2\n", &["-o=json", "-I0", "."], "2\n"),
    ("%TAG !! tag:q.com,2000:\n--- !!str 2\n", &["tag"], "tag:q.com,2000:str\n"),
    ("%TAG ! tag:yaml.org,2002:\n--- !str 2\n", &["-o=json", "-I0", "."], "\"2\"\n"),
    ("%TAG ! tag:yaml.org,2002:\n--- !str 2\n", &["tag"], "!!str\n"),

    // Merge keys under `--yaml-fix-merge-anchor-to-spec`.
    (
        "%TAG !! tag:q.com,2000:\n---\nbase: &b\n  x: 1\na:\n  !!merge <<: *b\n  x: 2\n",
        &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I0", "explode(.)"],
        "{\"base\":{\"x\":1},\"a\":{\"<<\":{\"x\":1},\"x\":2}}\n",
    ),
    (
        "%TAG ! tag:yaml.org,2002:\n---\nbase: &b\n  x: 1\na:\n  !merge <<: *b\n  x: 2\n",
        &["--yaml-fix-merge-anchor-to-spec", "-o=json", "-I0", "explode(.)"],
        "{\"base\":{\"x\":1},\"a\":{\"x\":2}}\n",
    ),

    // Mutations preserve custom resolved tags and drop mismatched core resolved tags.
    (
        "%TAG !! tag:q.com,2000:\n---\na: &x !!str 2\nb: *x\nc: !!str 5\n",
        &[".c = 9"],
        "a: &x !<tag:q.com,2000:str> 2\nb: *x\nc: !<tag:q.com,2000:str> 9\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: &x !!str 2\nb: *x\nc: !!str 5\n",
        &[".c = \"hi\""],
        "a: &x !<tag:q.com,2000:str> 2\nb: *x\nc: !<tag:q.com,2000:str> hi\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: &x !!str 2\nb: *x\nc: !!str 5\n",
        &[".c |= . + 1"],
        "a: &x !<tag:q.com,2000:str> 2\nb: *x\nc: !<tag:q.com,2000:str> 6\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: &x !!str 2\nb: *x\nc: !!str 5\n",
        &["del(.b)"],
        "a: &x !<tag:q.com,2000:str> 2\nc: !<tag:q.com,2000:str> 5\n",
    ),
    (
        "%TAG ! tag:yaml.org,2002:\n---\na: !str 2\nb: !int \"2\"\n",
        &[".a = 5"],
        "a: 5\nb: !!int \"2\"\n",
    ),
    (
        "%TAG ! tag:yaml.org,2002:\n---\na: !str 2\nb: !int \"2\"\n",
        &[".a = \"hi\""],
        "a: !!str hi\nb: !!int \"2\"\n",
    ),
    (
        "%TAG ! tag:yaml.org,2002:\n---\na: !str 2\nb: !int \"2\"\n",
        &[".b = 5"],
        "a: !!str 2\nb: !!int \"5\"\n",
    ),

    // `from_yaml` decodes with the document's `%TAG` handles.
    ("\"%TAG !! tag:q.com,2000:\\n---\\nb: !!str 2\\n\"\n", &["-o=json", "-I0", "from_yaml | .b + 1"], "3\n"),
    ("\"%TAG !! tag:q.com,2000:\\n---\\nb: !!str 2\\n\"\n", &["-o=json", "-I0", "from_yaml"], "{\"b\":2}\n"),
    ("\"%TAG ! tag:yaml.org,2002:\\n---\\nb: !str 2\\n\"\n", &["-o=json", "-I0", "from_yaml | .b + 1"], "\"21\"\n"),
    ("\"%TAG ! tag:yaml.org,2002:\\n---\\nb: !str 2\\n\"\n", &["-o=json", "-I0", "from_yaml"], "{\"b\":\"2\"}\n"),

    // Escapes and `!` in suffixes under `%TAG !` and `%TAG !!`.
    (
        "%TAG !! tag:q.com,2000:\n---\na: !!a%20b 2\nb: !!p!q 2\nc: !!!x 2\n",
        &["."],
        "a: !<tag:q.com,2000:a%20b> 2\nb: !<tag:q.com,2000:p%21q> 2\nc: !<tag:q.com,2000:%21x> 2\n",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: !!a%20b 2\nb: !!p!q 2\nc: !!!x 2\n",
        &["-o=json", "-I0", "[.a, .b, .c] | map(tag)"],
        "[\"tag:q.com,2000:a b\",\"tag:q.com,2000:p!q\",\"tag:q.com,2000:!x\"]\n",
    ),
    (
        "%TAG ! tag:p.com,2000:\n---\na: !a/b!c 2\nb: !a%20b!c 2\n",
        &["."],
        "a: !<tag:p.com,2000:a/b%21c> 2\nb: !<tag:p.com,2000:a%20b%21c> 2\n",
    ),
    (
        "%TAG ! tag:p.com,2000:\n---\na: !a/b!c 2\nb: !a%20b!c 2\n",
        &["-o=json", "-I0", "[.a, .b] | map(tag)"],
        "[\"tag:p.com,2000:a/b!c\",\"tag:p.com,2000:a b!c\"]\n",
    ),
];

const REFUSED: &[(&str, &str)] = &[
    (
        "%TAG ! tag:p.com,2000:\n---\na: !a%zz 1\n",
        "did not find URI escaped octet",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: !!a%FF 1\n",
        "found an incorrect leading UTF-8 octet",
    ),
    (
        "%TAG !! tag:q.com,2000:\n---\na: !! 1\n",
        "did not find expected tag URI",
    ),
    (
        "%TAG ! tag:p.com,2000:\n---\na: !e!x 1\n",
        "found undefined tag handle",
    ),
];

#[test]
fn redefined_primary_and_secondary_tag_handles_resolve_and_retype_7363() -> Result<()> {
    for &(document, args, stdout) in ROWS {
        let (filter, flags) = args.split_last().expect("a filter");
        let (out, code) = run_yq_stdin(filter, document, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (stdout, 0),
            "{args:?} on {document:?}"
        );
    }
    Ok(())
}

#[test]
fn redefined_primary_or_secondary_handle_still_refuses_bad_escapes_and_handles_7363() -> Result<()>
{
    for &(document, reason) in REFUSED {
        let (out, err, code) = run_yq_stdin_with_stderr(".", document, &[])?;
        assert_eq!(out, "", "{document:?}");
        assert_ne!(code, 0, "{document:?}");
        assert!(err.contains(reason), "{document:?}: {err}");
    }
    Ok(())
}
