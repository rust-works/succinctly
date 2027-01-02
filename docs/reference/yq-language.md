# yq Query Language Reference

[Home](../../) > [Docs](../) > [Reference](./) > yq Language

## Overview

The `yq` command provides YAML querying using jq-compatible syntax. It supports all features from the [jq Language Reference](jq-language.md) plus YAML-specific extensions.

**YAML 1.2 Compliance**: See [YAML 1.2 Compliance](../compliance/yaml/1.2.md) for details on type handling, including the Norway problem, sexagesimal numbers, and boolean recognition.

## Implementation Status Summary

| Category                  | Status            | Coverage |
|---------------------------|-------------------|----------|
| All jq features           | Fully implemented | 100%     |
| YAML metadata functions   | Fully implemented | 100%     |
| yq-specific operators     | Fully implemented | 95%      |
| Date/time operators       | Fully implemented | 95%      |
| Format encoders           | Fully implemented | 90%      |
| Multi-document support    | Fully implemented | 100%     |
| Anchors/aliases           | Fully implemented | 95%      |

"All jq features" means the full jq language is available; a subset of jq's
*builtins* that real yq's own lexer rejects (`paths`, `getpath`, `limit`,
`gsub`/`scan`/`splits`, `leaf_paths`, etc.) is off by default and requires
`--jq-extensions` — see [Gated jq Builtins](#gated-jq-builtins---jq-extensions)
below.

---

## Performance

### Apple M1 Max

| Size   | succinctly          | system yq           | Speedup   |
|--------|---------------------|---------------------|-----------|
| 10KB   | 4.2 ms (2.3 MiB/s)  | 8.4 ms (1.2 MiB/s)  | **2.0x**  |
| 100KB  | 5.5 ms (16.8 MiB/s) | 20.6 ms (4.5 MiB/s) | **3.8x**  |
| 1MB    | 15.3 ms (60.2 MiB/s)| 120.7 ms (7.6 MiB/s)| **7.9x**  |

### AMD Ryzen 9 7950X

| Size   | succinctly            | system yq             | Speedup   |
|--------|-----------------------|-----------------------|-----------|
| 10KB   | 1.63 ms (6.0 MiB/s)   | 64.6 ms (155 KiB/s)   | **40x**   |
| 100KB  | 2.78 ms (33.1 MiB/s)  | 79.6 ms (1.2 MiB/s)   | **29x**   |
| 1MB    | 13.2 ms (69.7 MiB/s)  | 210.5 ms (4.4 MiB/s)  | **16x**   |

---

## jq Compatibility

Most of the [jq Language Reference](jq-language.md) works with yq, but real yq's lexer rejects much of it, so the jq-only names need `--jq-extensions` (see [Gated jq Builtins](#gated-jq-builtins---jq-extensions)). These work by default:

- Path expressions (`.foo`, `.[0]`, `.[]`, `..`), and `...`, the walk of `..` that also yields each mapping key before its value (`[...] | length` is 7 over `a:` / `  b: x` / `  c: y`, where `[..] | length` is 4; #7069, [limits](../compliance/yq/limitations.md))
- Operators (arithmetic, comparison, boolean, pipe, comma)
- Array/object operations (`keys`, `sort`, `group_by`, etc.)
- String functions (`split`, `join`, `test`, `match`, etc.)
- Control flow through yq's own forms (`select`, `//`, `with`); `if`/`then`/`else`, `try`/`catch`, `reduce`, `foreach` and `label` need `--jq-extensions`
- User-defined functions (`def name: body;`) need `--jq-extensions`
- Variable binding (`as $var`)
- Assignment operators (`=`, `|=`, `+=`, `-=`, `*=`); `/=`, `%=` and `//=` need `--jq-extensions`, as yq has no such operators (#6981)
- Format strings (`@json`, `@csv`, `@base64`, etc.)

### Object construction follows yq's grammar, not jq's (#2783)

yq's `{...}` is `{ expr : expr , ... }`: a key is an ordinary expression, and an identifier
by itself is not a token. `succinctly yq` matches:

```bash
printf 'a: 1\n' | succinctly yq '{"x": .a}'          # x: 1
printf 'a: 1\n' | succinctly yq '{.a: 5}'            # 1: 5 (a key is an expression)
printf 'a: 1\n' | succinctly yq '{b: 2}'             # error: bare identifier keys are not yq syntax
printf 'a: 1\n' | succinctly yq --jq-extensions '{b: 2}'   # b: 2
```

The jq sugar (`{b: 2}`, `{x}` for `{x: .x}`) needs `--jq-extensions`. `{$a}` is never that
sugar: it is a bare entry, which yq's `COLLECT_OBJECT` collects by whatever shape its value
has (`1 as $a | {$a}` prints nothing). See the
[limitations entry](../compliance/yq/limitations.md#object-construction-yqs--is-collect_object-not-jqs-sugar-2783)
for the full table.

### `with`, `to_number`, `from_json`, `from_yaml`, `to_json` and `to_yaml` (#4206)

```bash
echo '{"a": {"b": 1}}' | succinctly yq -o=json '.a |= (.c = 2) | with(.a; .d = 3)'   # {"a":{"b":1,"c":2,"d":3}}
echo '{"a": 1}' | succinctly yq -o=json 'with(.a; . + 1)'                            # {"a":1} -- only assignments take effect
echo '"12"'            | succinctly yq 'to_number'                                       # 12
echo '"a: 1"'          | succinctly yq 'from_yaml'                                       # a: 1
echo '{"a": [1]}'      | succinctly yq -o=json 'to_json'                                 # "{\n  \"a\": [\n    1\n  ]\n}\n"
echo '{"a": [1]}'      | succinctly yq -o=json 'to_json(0)'                              # "{\"a\":[1]}"
echo '{"a": [1]}'      | succinctly yq -o=json 'to_yaml'                                 # "a:\n  - 1\n"
```

`with(path; update)` applies the assignments inside `update` (all of them, in order) to each
node `path` names and discards the value of anything else; a missing path is created as `|=`
does. `from_json` and `from_yaml` both decode YAML and answer the first document of a string
(a non-string passes through). `to_json` is the value as JSON text with two spaces of indent and
a trailing line break, `to_json(N)` takes the indent (`0` is compact with no line break), and
`to_yaml` / `to_yaml(N)` is the `@yaml` encoder (yq reads an indent of `0` as four spaces and `1`
as two). The indent must be a non-negative integer literal directly after the name, as in yq.
`tojson` is `to_json` (#6158).
A text that was decoded, edited in place and encoded again ends with a line break only if it had one
(`.y |= (from_yaml | .a = 2 | to_yaml)`, #10132); the cases that still add one are in
[limitations.md](../compliance/yq/limitations.md).

### `ref` (#7069)

`PATH ref $x | BODY` binds `$x` to the node at `PATH`, where `as` binds a copy, so a write through `$x`
changes the document:

```bash
printf 'a:\n  b: 1 # n\n' | succinctly yq '.a.b ref $x | $x = 2 | $x style="double"'   # b: "2" # n
printf 'a:\n  b: 1 # n\n' | succinctly yq '.a.b as $x | $x = 2'                         # b: 1 # n
```

`ref` has to start the filter, and `PATH` is fields and indexes that name one node of the document. The
stages of `BODY` it takes are listed in
[limitations.md](../compliance/yq/limitations.md); any other is an error.

### `envsubst` (#4872)

```bash
FOO=bar succinctly yq -n '"hi $FOO ${FOO} ${MISSING:-def} $$5" | envsubst'   # hi bar bar def $5
succinctly yq '.[] |= envsubst(nu, ne)' values.yaml    # an unset or empty variable is an error
```

`$VAR`, `${VAR}`, `${VAR:-d}`, `${VAR-d}`, `${VAR:=d}`, `${VAR:+a}` and `$$` (a literal `$`) are
replaced from the environment, as yq's `a8m/envsubst` does. The flags are `nu` (an unset variable is
an error), `ne` (a variable that is set but empty is an error) and `ff` (stop at the first error
instead of listing all); `envsubst(nu, ne)` combines them. An operand is substituted only when it is a
lone `$VAR` (`${X:-$Y}`): `${X:-/home/$Y}` is `/home/$Y`, as in yq (#10204). A non-string is an error
(`cannot substitute with !!map, ...`): use `|=` on the strings. A `${` that is not followed by a
variable name (`${-}`, `${ }`) is only approximated; see the
[limitations entry](../compliance/yq/limitations.md#envsubst-4872).

### Operator precedence differs on `|`, `,` and `and`/`or`

The [jq operator-precedence table](jq-language.md#operator-precedence) applies in
yq mode **except at its loosest levels, which yq orders differently** (#2420,
#2506). Real yq's parser is a shunting-yard operator-precedence parser, and its
own table (`pkg/yqlib/operation.go`, v4.53.3) reads, loosest first:

```text
,(10)  <  and/or(20)  <  |(30)  <  = == < (40)  <  + - * / // (42)  <  select map(52)
```

where jq's `parser.y` reads `|  <  ,  <  //  <  =  <  or  <  and  <  ==  <  + -  <  * /`.
`succinctly yq` follows yq, `succinctly jq` follows jq (ADR-0018 rule 2: the
mode decides, not the input format).

#### `|` binds tighter than `,`

| Filter               | `succinctly yq` / `yq` | `succinctly jq` / `jq` |
|----------------------|------------------------|------------------------|
| `.a, .b \| . + 10`   | `1` `12`               | `11` `12`              |
| `[.a, .b \| . + 10]` | `[1,12]`               | `[11,12]`              |
| `(.a, .b) \| . + 10` | `11` `12`              | `11` `12`              |
| `.a, (.b \| . + 10)` | `1` `12`               | `1` `12`               |

(on `a: 1`/`b: 2`.) It is a fixed entry in yq's operator table, so it holds at
every nesting depth. Explicit parentheses restore jq's grouping, on either side
of the comma, because they are a boundary the shunting yard cannot see across;
construction brackets do not, since `[...]` scopes evaluation rather than
precedence.

The body of an `as` binding is one of those pipe chains, so the binding does not
reach past a comma (#4183): `1 as $z | $z, $z + 1` is `(1 as $z | $z), ($z + 1)`,
and the `$z` after the comma is unbound, which reads as nothing (`1`, `1`). Write
`1 as $z | ($z, $z + 1)` to keep it in scope (`1`, `2`). `.items[] as $i | $i.name,
$i.id` therefore prints only the names. The same holds for the body's `and`/`or`.

#### `and`/`or` bind looser than `|`, `=` and `//`, and chain to the right

yq ranks `and` and `or` at the *same* precedence (20), below `|` (30) and below
`=`/`==` (40) and `//` (42) — all three the opposite way round from jq, where
`|`, `,`, `//` and `=` are all looser than `or`/`and`. And because yq's
shunting yard pops a stacked operator only on *strictly* greater precedence, an
equal-precedence `and`/`or` chain nests to the **right**, where jq ranks `and`
above `or` and chains to the left (#2506):

| Filter                    | `succinctly yq` / `yq` | `succinctly jq` / `jq` |
|---------------------------|------------------------|------------------------|
| `.a \| true and .b`       | `false`                | `true`                 |
| `.a \| true and .a.b`     | `true`                 | `false`                |
| `.a \| .c or .b`          | `false`                | `true`                 |
| `.x and .a \| .b`         | `true`                 | *(error)*              |
| `.a.b // .a.zz or false`  | `true`                 | `1`                    |
| `false and true or true`  | `false`                | `true`                 |

(on `a: {b: 1, c: false}`/`x: true`.) `.a | true and .b` groups as
`(.a | true) and .b`, so the right operand's `.b` is read at the *document
root*, where it is absent — not at `.a`, where it is `1`. Writing the grouping
out with parentheses gives the same answer in both tools: `.a | (true and .b)`
is `true` everywhere, `(.a | true) and .b` is `false` everywhere. Nothing about
how an operand is *evaluated* differs between the modes.

A parenthesised argument is a boundary the shunting yard cannot see across, so
the level reappears inside one and the common `select(.x and .y)` idiom is
unaffected: `.items[] | select(.name and .value)` filters per element in both
modes, exactly as in jq.

#### `+ - * / % //` are one precedence and fold to the right (#5630)

The six operators at yq's level 42 tie, and the comparisons and assignments tie at 40. Because the
shunting yard pops only a *strictly* higher precedence, each tie folds from the right, where jq
ranks `*` `/` `%` above `+` `-` and folds to the left:

| Filter         | `succinctly yq` / `yq` | `succinctly jq` / `jq` |
|----------------|------------------------|------------------------|
| `2 * 3 + 4`    | `14`                   | `10`                   |
| `10 - 3 - 2`   | `9`                    | `5`                    |
| `100 / 10 / 5` | `50`                   | `2`                    |
| `2 == 1 // 2`  | `false`                | `2`                    |

`//` sits in the same level, so `1 // 2 == 2` is `(1 // 2) == 2`; `x == y = z` is
`x == (y = z)`. Parentheses restore the conventional grouping.

### Unquoted field names: `*`, `?` and a leading digit (#2800)

Real yq reads an unquoted `.name` as any run of name bytes, so a mapping key is matched
by its *text* with the same wildcard (`*` zero or more bytes, `?` exactly one) the `==` rule
below uses, and `succinctly yq` follows:

| Filter (on `abc: 1 / abd: 2 / x: 3 / 1: y`) | `succinctly yq` / `yq` |
|---------------------------------------------|------------------------|
| `.ab*`, `.["ab*"]`                          | `1`, `2`               |
| `.*`                                        | `1`, `2`, `3`, `"y"`   |
| `.a?c`, `.*c`                               | `1`                    |
| `.1`, `.["1"]`                              | `"y"`                  |
| `.a*2`                                      | `null` (the key `a*2`) |
| `.a * 2`                                    | the product            |
| `.ab* = 9`                                  | every match written    |
| `has(1)`                                    | `true`                 |

A space is what makes `*` an operator (`.a * 2`, `.a *2`); `.a*=2` is the assignment `.a* = 2`.
A pattern finds a typed key by its text too (`*` matches `1: y`, `true: t` and `1.5: w`).
`succinctly jq` keeps `*` an operator (`.a*2` is a product) and has no digit-leading field.
A numeric, boolean or `null` *index* finds a mapping's member by the same text (`.[1]` is the `1:`
member, `.[true]` the `true:` one, `.[1] = "z"` updates it or creates the key `1`); a miss is `null`.
The same holds for every other operator character straight after a `.` or a name (#4237): yq's
unquoted name runs to the next space or one of ``; } { : [ ] , | . ( ) = ! `` and a newline, so
`.a+1`, `.a>1`, `.a<3`, `.a%2`, `.>1` and `.+1` are the keys `a+1`, `a>1`, ... and not a sum or a
comparison (`.a + 1`, `.a >1` and `. > 1` are), and `.a>=1` is the assignment `.a> = 1`. `=` and `!`
are never part of a name, so `.a==1` and `.a!=1` compare. `succinctly jq` keeps them operators.

### `==`/`!=` compare scalars by text, with a wildcard on the right

Real yq's equality is not jq's typed equality (#2785). Between two scalars it
compares the nodes' *text*, and the right-hand operand is a wildcard pattern:
`*` matches zero or more bytes, `?` exactly one byte, nothing else is special.
A `null` on the left is equal only to a `null` on the right. `succinctly yq`
follows yq, `succinctly jq` follows jq:

| Filter                            | `succinctly yq` / `yq` | `succinctly jq` / `jq` |
|-----------------------------------|------------------------|------------------------|
| `1 == "1"`                        | `true`                 | `false`                |
| `true == "true"`                  | `true`                 | `false`                |
| `1 == 1.0`                        | `false`                | `true`                 |
| `"abc" == "a*"`                   | `true`                 | `false`                |
| `"a*" == "abc"`                   | `false`                | `false`                |
| `null == "null"`                  | `false`                | `false`                |
| `"null" == null`                  | `true`                 | `false`                |
| `.[] \| select(key == "ab*")`     | every `ab…` member     | *(no match)*           |

Only `==`/`!=` take this rule (no wildcard in the dedup builtins: `unique`, `unique_by` and
`group_by` key an ordered map on the same text and keep first-occurrence order, so
`[1, "1"] | unique` is `[1]` and `[3,1,2,1] | unique` is `[3,1,2]`). `sort` and `sort_by`
follow yq's own comparator (null, then bools, integers numerically, otherwise the node text,
containers tied) and Go's stable sort, so `[2, "10", 3] | sort` is `["10",2,3]`; `min`/`max`
and the ordering operators keep jq's ordering, and `contains` its typed equality (see
[limitations.md](../compliance/yq/limitations.md) for the recorded gaps). A pairing
that holds an array or object is never equal, as in yq: `[1] == [1]`, `{} == {}` and
`. == .` are `false` and `!=` is `true`, so `select(. == .)` keeps only the scalars.

Because a mapping key is resolved with the same scalar rules as a value, a
typed key (`1: x`, `true: y`, `null: z`) is an `!!int`/`!!bool`/`!!null` node
through `key`, `keys`, `to_entries` and `with_entries`, and `select(key == 1)`
and `select(key == "1")` both match it:

```bash
printf '1: x\ntrue: y\n"2": v\n' | succinctly yq -o json '[.[] | key]'      # [1, true, "2"]
printf '1: x\ntrue: y\n"2": v\n' | succinctly yq '[.[] | key | tag]'         # !!int, !!bool, !!str
printf '1: x\n2: y\n' | succinctly yq 'with_entries(.key |= . + 1)'          # 2: x, 3: y
```

---

## YAML-Specific Features

### Metadata Functions

These functions access YAML-specific metadata not available in JSON:

| Function   | Description                        | Example Output                          |
|------------|------------------------------------|-----------------------------------------|
| `tag`      | YAML type tag                      | `!!str`, `!!int`, `!!map`               |
| `type`     | Alias of `tag` in yq mode (#2516)  | `!!str`, `!!int`, `!!map`               |
| `anchor`   | Anchor name for nodes with `&name` | `"myanchor"` or `""`                    |
| `alias`    | Node text; `*alias` anchor name    | `"myanchor"`, `"1.50"`, `""`            |
| `style`    | Scalar/collection style            | `"double"`, `"literal"`, `"flow"`       |
| `kind`     | Node kind                          | `"scalar"`, `"seq"`, `"map"`, `"alias"` |
| `key`      | Current key when iterating         | `"name"` or `0`                         |
| `line`     | 1-based line number (*)            | `5`                                     |
| `column`   | 1-based column number (*)          | `3`                                     |

`alias` is yq's node `Value` (#5483): the anchor's name for an alias node, a scalar's own text (`1.50`,
`0x1F`) for any other scalar, `""` for a collection.
`PATH alias = "name"` makes the node a `*name` alias of `&name`; `succinctly yq` writes it only where an
earlier `&name` holds the same value, so it never prints an alias it could not read back (see the yq
limitations page).

(*) A node that carries a property reports the position of its first `&anchor`/`!tag`
token, not of its value: `b: &anc [1,2]` is column 4 (the `&`), as in yq (#2712).

```bash
# Get line numbers of all items
succinctly yq '.items[] | {"name": .name, "line": line}' file.yaml

# Find nodes with anchors
succinctly yq '.. | select(anchor != "")' file.yaml

# Get style of scalars
succinctly yq '.description | style' file.yaml
# Output: "literal" (for block scalar |)

# Expand every alias into a copy of its anchor's node, drop the anchors, expand `<<` merges
succinctly yq 'explode(.)' file.yaml

# The same for the nodes a path selects, and their descendants; the rest of the document keeps its aliases
succinctly yq 'explode(.spec.template)' file.yaml
```

`explode(f)` takes any path (#5483). Behind a navigation (`.a | explode(.)`) it runs too, except in a
document with an alias where the navigation is not a static path to one node that is there, or where a
mapping merges several sources or a source that merges itself (#10142). An alias outside `f` that
named an anchor `f` cleared is written as its value, not as a `*name` with no anchor, which yq writes
and cannot read back.

### Multi-Document Support

| Function           | Description                                   |
|--------------------|-----------------------------------------------|
| `document_index`   | 0-indexed document position in stream         |
| `di`               | Alias for `document_index`                    |
| `split_doc`        | Mark outputs as separate YAML documents       |

```bash
# Select second document only
succinctly yq 'select(di == 1)' multi.yaml

# Filter by document index
succinctly yq 'select(document_index == 0) | .metadata' multi.yaml

# Split array into separate documents
succinctly yq '.items[] | split_doc' file.yaml
# Output:
# item1
# ---
# item2
# ---
# item3
```

### Cross-File Operations

**Real yq surface, not a succinctly invention** — cross-file evaluation is real yq (`eval-all`), filed by [#715](https://github.com/rust-works/succinctly/issues/715) as a feature to implement, not as an extension. It carries an ordinary fidelity obligation under ADR-0018 rule 4, and the deviation noted below is tracked accordingly, not exempted under rule 5.

`--eval-all`/`--ea` evaluates the filter **once over the list of every document of every input file** (the default `eval` mode evaluates each document independently, low memory). That is real yq's own model, not a slurp: the filter never sees a containing array, so `.name`, `keys`, `length` and `del(.name)` all apply per document, and one output is printed per document.

Two operators behave differently under `--eval-all` than they do per document, and both for the same reason — real yq flags the initial document nodes `EvaluateTogether` (`pkg/yqlib/utils.go:85`) and only these two consult it:

- **`[E]` collects across the whole list**: `--eval-all '[.]'` is one array of every document. Anything that builds a new node clears the flag, so `--eval-all '.name | [.]'` is back to one array per document.
- **A binary operator runs both operands over the whole list** and emits every pairing: `--eval-all '. + {"z": 9}'` on two files prints four documents.
- **`//` runs both operands over the whole list** too (#7173): a truthy left output is kept, any other is replaced by every output of the right side over the list, so `--eval-all '.a // 5'` on three files of which one has `a` prints `1` and then six `5`.
- **`and` and `or` run both operands over the whole list** too (#7184), read-only: every left result is paired with every right result, a falsy left under `and` (a truthy one under `or`) decides without reading the right side, and a side with no output stands as one `null`. `--eval-all '(.k and .k)'` over three documents with a `k` is nine `true`.

`file_index`/`fileIndex`/`fi` returns the 0-indexed origin file position, and `document_index`/`documentIndex`/`di` the document's index within that file. Both answer on the ordinary multi-file path too, not just under `--eval-all`.

`filename` (#2648) returns the origin file's name exactly as it was typed on the command line (`./f1.yaml` stays `./f1.yaml`), `-` for stdin read with no file argument, and the empty string under `-n` (a literal `-` argument is not read as stdin yet, so it is not named either). It is real yq's builtin and not jq's, so `succinctly jq` keeps rejecting it as an undefined function. It reads the same origin `file_index` does, so it shares that builtin's reach: see [limitations](../compliance/yq/limitations.md#filename-file_index-and-document_index-for-load-and-metadata-assignments-2648) for the shapes where real yq answers differently.

| Function/Flag        | Description                                                          |
|----------------------|----------------------------------------------------------------------|
| `--eval-all`, `--ea` | Evaluate once over every document of every file, as one context list |
| `file_index`         | 0-indexed origin file position                                       |
| `fileIndex`          | Alias for `file_index` (real yq's own spelling)                      |
| `fi`                 | Short alias for `file_index`                                         |
| `filename`           | Origin file's name as given (`-` for stdin; empty under `-n`)        |

```bash
# One field count per document
succinctly yq --eval-all 'length' f1.yaml f2.yaml

# Select only documents from the first file
succinctly yq --eval-all 'select(file_index == 0)' f1.yaml f2.yaml

# Every document, in one array
succinctly yq --eval-all '[.]' f1.yaml f2.yaml

# Merge exactly two files (correct only when each contributes one document)
succinctly yq --eval-all 'select(file_index == 0) * select(file_index == 1)' f1.yaml f2.yaml

# General merge across any number of files: collect the documents into one
# array first, then fold it (`reduce` is a succinctly extension here -- real
# yq's lexer rejects it)
succinctly yq --jq-extensions --eval-all '[.] | reduce .[] as $item ({}; . * $item)' f1.yaml f2.yaml f3.yaml
```

**Changed in this release**: the `.[] |` prefix the previous version of this section used (`--eval-all '.[] | select(file_index == 0)'`) is no longer the idiom — `.[]` now iterates each *document's* own members, exactly as real yq's does. `file_index`/`key`/`document_index`/`path`/`parent` resolve relative to their own document through `.`/`.[]`/`.field` navigation, comparisons, `select(...)`, `map(...)`, `if/then/else`, `try/catch`, comma, `label`, array literals (`[...]`), and user-defined functions — but not inside object literals (`{...}`) or `any`/`all`, where they fall back to `0` (see [Known Limitations](#known-limitations)). `--eval-all` is incompatible with `--slurp`, `--inplace`, `--raw-input`, `--split-exp`, and `--front-matter`.

### yq-Specific Operators

| Operator            | Description                                           | Example                         |
|---------------------|-------------------------------------------------------|---------------------------------|
| `pick(keys)`        | Select only specified keys                            | `pick(["a", "b"])`              |
| `omit(keys)`        | Remove specified keys (inverse of pick)               | `omit(["temp", "debug"])`       |
| `shuffle`           | Randomly shuffle array elements                       | `[1,2,3] \| shuffle`            |
| `pivot`             | Transpose arrays/objects (SQL-style)                  | `[[1,2],[3,4]] \| pivot`        |
| `load(file)`        | Load external YAML/JSON file                          | `load("config.yaml")`           |
| `load_str(file)`    | The file's text, unparsed                             | `load_str("notes.txt")`         |
| `load_base64(file)` | The file's text, base64-decoded                       | `load_base64("key.b64")`        |
| `parent`            | Return parent node                                    | `.. \| select(.name) \| parent` |
| `parent(n)`         | Return nth parent node                                | `parent(2)`                     |
| `parents`           | The node's ancestors, nearest first                   | `.a.b[1].c \| parents`          |
| `root`              | The document's root node (`parent(-1)`)               | `.a.b[1].c \| root`             |
| `is_key`            | Whether the node is a mapping key node                | `.a \| key \| is_key`           |
| `downcase`          | Lowercase (Unicode simple mapping)                    | `"HELLO" \| downcase`           |
| `upcase`            | Uppercase (Unicode simple mapping)                    | `"hello" \| upcase`             |
| `sort_keys(f)`      | Sort a mapping's own keys, shallow (yq only)          | `sort_keys(.)`                  |

`succinctly yq` accepts the other spellings of an operator that yq's lexer does (#6078): `lineComment`, `headComment` and `footComment`; `documentIndex`; `fileName`/`file_name` and `fileindex`; `splitDoc`; `mapvalues`, `groupby`, `sortby`, `uniqueby` and `sortkeys`; `toentries`/`toEntries`, `fromentries`/`fromEntries` and `withentries`/`withEntries`; `fromunix` and `tounix`; and the spellings of `array_to_map` without one or both underscores. They are yq mode only: `succinctly jq 'groupby(.)'` is an undefined function.

`load`, `load_str` and `load_base64` read the file name as yq does (#6985): from the argument's first output only, a scalar by its text (`load(1)` opens the file `1`, a container is the empty name), and an argument with no output or `null` is `filename expression returned nil`. A file that cannot be read is `failed to load <name>: open <name>: no such file or directory` (`read <name>: is a directory` for a directory). `load_str` (also spelled `loadstr`, `str_load` and `strload`) keeps the bytes as they are, a byte-order mark included; `load_base64` (`loadbase64`) decodes them as `@base64d` decodes a string. The loaders other than `load` are yq mode only. A file that does not parse is `failed to load <name>: bad file '<name>': ...`.

```bash
# Remove keys from object
echo '{a: 1, b: 2, c: 3}' | succinctly yq 'omit(["a", "c"])'
# Output: {b: 2}

# Transpose array of arrays
echo '[[a, b], [x, y]]' | succinctly yq 'pivot'
# Output: [[a, x], [b, y]]

# Transpose array of objects
echo '[{name: "Alice", age: 30}, {name: "Bob", age: 25}]' | succinctly yq 'pivot'
# Output: {name: ["Alice", "Bob"], age: [30, 25]}

# Load external file
succinctly yq '. + {"config": load("defaults.yaml")}' input.yaml

# Get parent of matching node
succinctly yq '.. | select(.name == "target") | parent' file.yaml

# Case conversion (real yq spellings, confirmed live against v4.53.3)
echo '"HELLO"' | succinctly yq 'downcase'
# Output: hello
```

Real yq's lexer rejects jq's own `ascii_downcase`/`ascii_upcase` spellings
outright (`invalid input text`) -- those are gated behind `--jq-extensions`
like the rest of the jq-only surface (see
[Gated jq Builtins](#gated-jq-builtins---jq-extensions)), while `downcase`/
`upcase` are always on (#2462).

### Merge-Flag Suffixes on `*`/`*=`

Real yq extends the `*`/`*=` merge operator with combinable flag suffixes.
They go directly after `*` for the plain (non-assign) form, or after `*=`
for the in-place form — never between `*` and `=` (`.a *+= .b` is not
valid; the flags belong after the `=`, e.g. `.a *=+ .b`). Flags combine
freely in any order and duplicates are harmless (`*+d` ≡ `*d+` ≡ `*++dd`).

| Flag | Meaning                                                                                    |
|------|--------------------------------------------------------------------------------------------|
| `+`  | Append arrays instead of replacing them                                                    |
| `?`  | Only update fields/indices that already exist; never create new                            |
| `n`  | Only write fields/indices that don't already exist (or are `null`)                         |
| `d`  | Deep-merge arrays: treat them like objects, merging by index                               |
| `c`  | Clobber custom tags (parsed but a no-op today — no tag data exists to preserve or clobber) |

```bash
printf 'a: [1, 2]\nb: [3, 4]\n' | succinctly yq '.a *=+ .b'
# a: [1, 2, 3, 4]

printf 'a:\n  thing: one\n  cat: frog\nb:\n  missing: two\n  thing: two\n' \
  | succinctly yq '.a *=? .b'
# a: {thing: two, cat: frog}          — ? blocks new key "missing"

printf 'a:\n  thing: one\n  cat: frog\nb:\n  missing: two\n  thing: two\n' \
  | succinctly yq '.a *=n .b'
# a: {thing: one, cat: frog, missing: two}   — n blocks overwriting existing "thing"

# d: deep-merge arrays by index, like objects keyed by index
printf 'a: [{name: fred, age: 12}, {name: bob, age: 32}]\nb: [{name: fred, age: 34}]\n' \
  | succinctly yq '.a *=d .b'
# a: [{name: fred, age: 34}, {name: bob, age: 32}]
```

**Notes and known divergences from real yq:**

- Plain unflagged `*`/`*=` on two arrays replaces the left side wholesale
  with the right — this is yq-only; `succinctly jq` still errors on array
  `*` (real jq has no array-merge concept at all).
- `null` acts as an empty container on either side of a yq-mode merge: a
  null (or absent, since `.a` on a missing key evaluates to `null`) *left*
  operand merges as if it started from `{}`/`[]` — so `.a *=n .b` on
  `a: null` writes the full `.b` in, and `.a *=? .b` on an absent `.a`
  leaves it as `a: {}` (blocked by `?`, not `a: null`). A null *right*
  operand is always a no-op — `.a *= null` (with or without flags) leaves
  `.a` untouched, whatever it is. This only applies to yq mode; jq mode has
  no such exception and errors on every `null`-involving `*` pairing
  (#1175).
- `?`/`n` propagate through every nesting depth: a parent key that already
  exists still gets recursed into so its own new children can be added or
  blocked individually. Combining `?` and `n` is an AND of both gates (net
  effect: only touch a field that already exists and is currently `null`).
- `+`/`d` combined on the same array is a deliberate simplification: real
  yq's own combined behavior here is an undocumented, untested-upstream
  quirk. succinctly makes `+` take clean priority instead (pure append, `d`
  ignored).
- `c` requires custom YAML tag preservation, which succinctly doesn't
  support anywhere yet (the parser rejects custom tags outright) — it's
  parsed for forward compatibility but has no observable effect.

### `sub`/`gsub` in yq mode

Real yq's bare, 2-arg `sub(re; s)` diverges from jq's: it replaces **every**
match, not just the first — jq's `sub` = first match only, `gsub` = all
matches; yq's bare `sub` behaves like jq's `gsub` unconditionally (#1069,
confirmed against yq v4.53.3):

```bash
echo '"aaa"' | succinctly yq 'sub("a"; "X")'
# "XXX" — every match replaced (unlike succinctly jq's identical-syntax "Xaa")

echo '"aaa"' | succinctly yq --jq-extensions 'gsub("a"; "X")'
# "XXX" — same result for a non-zero-width pattern like this one
```

Real yq also evaluates the replacement **once, against the input** (not per match against a
capture object) and expands it as a Go template (`$1`, `${name}`, `$$`) — #4905:

```bash
echo '"a1b"' | succinctly yq 'sub("a"; .)'                 # "a1b1b" (. is the input; succinctly jq reads a capture object there)
echo '"abab"' | succinctly yq 'sub("(b)"; "<$1>")'         # "a<b>a<b>"
```

yq reads the arguments of `sub` as the left and right child of whatever node holds them, so a comma spells the call as
well as `;` does, and it is how yq's own string-operators page writes it (#6769). The first item is the pattern and the
rest is the replacement, of which the first output is read:

```bash
echo '"dogs are great"' | succinctly yq 'sub("dogs", "cats")'        # "cats are great"
echo '"dogs are great"' | succinctly yq 'sub("dogs", "X", "Y")'      # "X are great"
```

`with_dtf(layout, expr)` takes the same comma. `succinctly jq` keeps refusing it, as jq does.

`gsub` (any arity), `scan`, and `splits` are not real yq builtins at all — real yq's own
lexer rejects them outright (confirmed live against yq v4.53.3, #1436). succinctly's `gsub`
support in yq mode is therefore a succinctly-only convenience, gated behind
`--jq-extensions` since #1512 (see [Gated jq Builtins](#gated-jq-builtins---jq-extensions)
below) rather than a verified match against an oracle that has nothing to compare against —
and, as of #1255 below, it's no longer a strict synonym for bare `sub` even internally: a
**zero-width-capable** pattern (`a*`, `x?`, `""`) makes the two diverge, since bare `sub`
picks up #1255's real-yq-verified Go-`regexp` iteration while `gsub` deliberately keeps the
original jq/Oniguruma-style iteration (there being no oracle for `gsub` to match instead):

```bash
echo '"bab"' | succinctly yq 'sub("a*"; "X")'                     # "XbXbX"  (Go-style, matches real yq)
echo '"bab"' | succinctly yq --jq-extensions 'gsub("a*"; "X")'    # "XbXXbX" (jq/Oniguruma-style, unchanged)
```

**Resolved (#1122):** the 3-arg `sub(re; s; flags)` form doesn't fit jq's
model or yq's own bare-`sub` model — real yq never evaluates `replacement`
or `flags` at all, and always does a global replace with the empty string
using only the pattern (near-certainly an upstream Go bug, not a designed
feature). succinctly now reproduces this bug-for-bug per
[ADR-0018](../adrs/adr-0018.md) rule 3:

```bash
echo '"aaa"' | succinctly yq 'sub("a"; "X"; "g")'
# "" — replacement and flags are never read; every match is deleted
```

### `eval`

`eval(expr)` reads each string `expr` yields as a yq expression and evaluates it against the
current node (#6081), so an expression can be stored in the document:

```bash
printf 'path: .a.b
a: {b: 7}
' | succinctly yq 'eval(.path)'
# 7

printf 'a: {b: 1}
' | succinctly yq 'eval(".a") = {"c": 2}'
# a: {c: 2}
```

A node that is not a scalar has no text, and the empty expression is the node itself. A
write through `eval` lands on the nodes the expression names. In jq mode the name stays
undefined, as in jq. See [docs/compliance/yq/limitations.md](../compliance/yq/limitations.md)
for where the answers differ from yq's.

### Date/Time Extensions

Beyond jq's standard date functions (`gmtime`, `localtime`, `mktime`, `strftime`,
`strptime`, `todate`, `fromdate`, `todateiso8601`, and `fromdateiso8601` all need
`--jq-extensions` -- see [Gated jq Builtins](#gated-jq-builtins---jq-extensions) for
the full list), yq has its own datetime operators (#5863). They work on a timestamp's
text, read with Go's `time.Parse` under the current layout -- RFC 3339
(`2006-01-02T15:04:05Z07:00`), with `2006-01-02` tried when that fails -- and written
back with Go's `time.Format`:

| Operator                 | Description                                                          | Example                                   |
|--------------------------|----------------------------------------------------------------------|-------------------------------------------|
| `+` / `-` a duration     | Add or subtract a Go duration (`3h10m`, `1.5h`, `-24h`)              | `.time += "3h10m"`                        |
| `format_datetime(f)`     | Write with Go layout `f`, read back as YAML (`"2006"` is a number)   | `.time \| format_datetime("Jan 2, 2006")` |
| `tz(zone)`               | Move to a zone: `UTC`, `Local`, or an IANA name                      | `.time \| tz("America/New_York")`         |
| `with_dtf(layout; expr)` | Use Go layout `layout` for every datetime operator inside `expr`     | `with_dtf("2006-01-02"; .d + "24h")`      |
| `now`                    | The current time, RFC 3339 in the local zone                         | `.updated = now`                          |
| `from_unix`              | Unix epoch to RFC 3339 in the local zone                             | `1705766400 \| from_unix`                 |
| `to_unix`                | A timestamp read under the layout, to whole Unix seconds             | `.time \| to_unix`                        |

```bash
printf 'time: 2026-01-01T00:00:00Z\n' | succinctly yq '.time += "3h10m"'
# time: 2026-01-01T03:10:00Z

printf 'time: 2026-01-01T00:00:00Z\n' | succinctly yq '.time | format_datetime("Monday, 02-Jan-06 at 3:04PM MST")'
# Thursday, 01-Jan-26 at 12:00AM UTC

printf 'time: 2026-01-01T00:00:00Z\n' | succinctly yq '.time | tz("Australia/Sydney")'
# 2026-01-01T11:00:00+11:00

printf 'd: 2026-01-01\n' | succinctly yq 'with_dtf("2006-01-02"; .d += "48h")'
# d: 2026-01-03

TZ=UTC succinctly yq -n '0 | from_unix'
# 1970-01-01T00:00:00Z
```

The local zone is the system zone, or the zone file `TZ` names; any other `TZ`, a POSIX string
such as `JST-9` included, is UTC, as in yq (and Windows builds always answer UTC). A string counts as a timestamp when it reads as
RFC 3339 or `2006-01-02`, quoted or not, where yq goes by the `!!timestamp` tag; see
[docs/compliance/yq/limitations.md](../compliance/yq/limitations.md) for that and the
other differences.

### Format Encoders

Beyond jq's standard formats (`@json`, `@csv`, `@base64`, etc.), yq adds:

| Format    | Description                        | Example Output           |
|-----------|------------------------------------|--------------------------|
| `@yaml`   | YAML block-style encoding          | `a: 1\nb: 2\n`           |
| `@props`  | Java properties format             | `key = value`            |

yq also spells three encoders as operators (#6985): `to_csv` (or `tocsv`) is `@csv`, `to_tsv` (`totsv`) is `@tsv` and `to_props` (`toprops`) is `@props`, yq mode only.

yq's codec operators over a string or a file (#6998), yq mode only: `from_props`, `from_csv` and `from_tsv` (`fromprops`, ...) read a string as `-p props`, `-p csv` and `-p tsv` read a file (the flags of the run apply), `from_xml` as `-p xml` does, and `to_xml` is `-o xml` of the value (indented by two whatever `-I` says, by `N` as `to_xml(N)`); `load_props` and `load_xml` read a file the same way, but without the `--xml-*` flags and `--properties-array-brackets` (#10234), behind `failed to load F: bad file 'F': ` for a decode error. A number, a boolean or `null` is decoded as its text (`null | from_xml` is the text `null`), a mapping or sequence as the empty string, which is `EOF` for props, CSV and TSV and `null` for XML.

yq's other `@` names are these operators too (#9063): `@xml` is `to_xml(0)`, and `@xmld`, `@yamld`, `@jsond`, `@propsd`, `@csvd` and `@tsvd` are `from_xml`, `from_yaml`, `from_json`, `from_props`, `from_csv` and `from_tsv`.

`@props` escapes as yq's properties encoder does (#4977): backslash, tab, newline, carriage return and
form feed become `\\`, `\t`, `\n`, `\r`, `\f`; a key also escapes every space and `:` (`a\ b = 1`), a value
only a leading space (`a = \  x`); everything else (`=`, `#`, `!`, non-ASCII) is written as it is, and a
root scalar is not escaped. A scalar whose joined key is empty (`{"": "v"}`) writes nothing.

```bash
# Encode as YAML string (block-style, trailing newline included, like yq)
echo '{a: 1, b: [2, 3]}' | succinctly yq -o json -I 0 '@yaml'
# Output: "a: 1\nb:\n  - 2\n  - 3\n"
# (yq keeps `b: [2, 3]` flow-style here because it remembers the source's style;
# an owned value carries none -- #739, #865)

# Encode as Java properties (every line ends with a newline, the last one too,
# so the printed result is followed by a blank line, as in yq)
echo '{database: "postgres", port: 5432}' | succinctly yq '@props'
# Output:
# database = postgres
# port = 5432
#

# Nested objects use dot-notation
echo '{db: {host: "localhost", port: 5432}}' | succinctly yq '@props'
# Output:
# db.host = localhost
# db.port = 5432
#
```

### Position-Based Navigation (Succinctly Extension)

Same as jq - see [jq Language Reference](jq-language.md#succinctly-extensions):

| Builtin                    | Description                                |
|----------------------------|--------------------------------------------|
| `at_offset(n)`             | Jump to node at byte offset n (0-indexed)  |
| `at_position(line; col)`   | Jump to node at line/column (1-indexed)    |

```bash
# Jump to node at byte offset
succinctly yq 'at_offset(10)' config.yaml

# Jump to node at line 5, column 3
succinctly yq 'at_position(5; 3)' config.yaml
```

### `if` with no `else`

Real yq's lexer rejects `if` outright, so `succinctly yq`'s support for it is itself an
extension, gated behind `--jq-extensions` (#4808; see the construct list just below). It matches jq 1.7's own definition rather
than inventing a separate yq answer: `if A then B end` desugars to `if A then B else . end`,
so a falsy condition passes the input through unchanged, not `null` (#3408) —
`printf 'a: false\n' | succinctly yq --jq-extensions '.a | if . then "x" end'` is `false`, not `null`.

### `any_c(f)` / `all_c(f)`

Real yq's predicate spelling of `any`/`all` (its `any(f)` does not parse; `succinctly yq` gates
the jq spelling behind `--jq-extensions`, #2005). They are native, so they need no flag, and exist
in yq mode only. All behaviour below is captured from yq v4.53.3 (#3966):

- the input must be an array; a mapping or a scalar is the bare form's error
  (`any only supports arrays, was !!map`), not an iteration;
- `f` runs to completion for an element and only its **first** output decides it
  (`[1,5] | any_c(false, true)` is `false`), so an error in a *later* output still raises
  (`[1,2] | any_c(true, error("x"))` is `Error: x`); an element whose `f` yields nothing is
  skipped (`[1,5] | all_c(select(. > 9))` is `true`);
- `f` is evaluated read-only, so an *absent* key is no output and the element is skipped, while an
  explicit `null` is a falsy output: `[{"b":1}] | all_c(.a)` is `true`, `[{"a":null}] | all_c(.a)`
  is `false`;
- `any_c` stops at the first truthy element and `all_c` at the first falsy one;
- arguments after the first (`any_c(f; g)`) are parsed and never evaluated, and the form then
  behaves as a predicate that yields nothing: `any_c(.; .)` is `false`, `all_c(.; .)` is `true`.

### Path context through jq-only constructs

A `key`/`parent`/`path`/`file_index` read *after* a construct real yq's lexer rejects
(`if`, `try`, `?`, `label`, `def`, `reduce`, `foreach`, `limit`, `last`, destructuring `as`)
has no yq answer to match; `succinctly yq --jq-extensions` places such a value by its
tree-structural rules (see [jq Language Reference](jq-language.md#where-a-value-stands-for-position-extensions-8611-decision-d2-b)
for `succinctly jq`'s unified D2-b rule).

Two related extensions, both placed by the same model: `parent(n)` accepts a *computed*
`n` under `--jq-extensions` (real yq accepts only a literal -- `parent(0+1)` is `bad expression` in v4.53.3, and so it is here without the flag, #10289), one hop
per output of `n`, and `..` carries path context to every node it reaches (`[.. | key]` is
`["a","b","e","c",0,1,...]` in real yq; succinctly matched it only from spine 2416's walk
residue on, #2428).

### Gated jq Builtins (--jq-extensions)

Real yq's own lexer rejects a chunk of the jq language outright — these
builtins have no yq token at all, confirmed live against yq v4.53.3. Rather
than silently accepting broader syntax than the reference it's meant to
match, `succinctly yq` rejects them too by default (a parse error naming
`--jq-extensions`); passing the flag opts back into the jq-compatible
surface (#1512):

| Builtin                                              | Description                                   |
|------------------------------------------------------|-----------------------------------------------|
| `paths`, `paths(f)`, `leaf_paths`                    | Paths to every node / every leaf node         |
| `path(f)`                                            | Path to values selected by `f` (#2430)        |
| `getpath(path)`                                      | Value at a path array                         |
| `tostream`, `fromstream(f)`, `truncate_stream(f)`    | Streaming event representation                |
| `IN(s)`, `IN(src; s)`                                | Membership test                               |
| `ltrimstr(s)`                                        | Strip a leading string prefix                 |
| `limit(n; f)`                                        | First `n` outputs of `f`                      |
| `last`, `last(f)`                                    | Last element / last output of `f` (#3560)     |
| `isempty(f)`                                         | True if `f` produces no output                |
| `debug`, `debug(msg)`                                | Print to stderr, pass value through           |
| `infinite`, `isnan`                                  | IEEE 754 infinity literal / NaN test          |
| `nan`, `isinfinite`, `isnormal`, `isfinite`          | IEEE 754 NaN literal / classification (#1885) |
| `gsub(re; s)`, `scan(re)`, `splits(re)`              | Not real yq builtins at any arity (#1436)     |
| `inside(s)`                                          | Membership test, `contains`'s inverse         |
| `startswith(s)`, `endswith(s)`                       | String prefix / suffix test                   |
| `rtrimstr(s)`                                        | Strip a trailing string suffix                |
| `index(s)`, `rindex(s)`, `indices(s)`                | First / last / all match positions            |
| `range(n)`, `range(from; to)`, `range(from; to; by)` | Numeric generator                             |
| `nth(n)`, `nth(n; f)`                                | The `n`th value / output of `f`               |
| `combinations`, `combinations(n)`                    | Cartesian product of an array of arrays       |
| `pow(base; exp)`                                     | Exponentiation                                |
| `bsearch(target)`                                    | Binary search index in a sorted array         |
| `transpose`                                          | Transpose an array of arrays, `null`-padded (#3954) |
| `strftime(fmt)`, `strptime(fmt)`                     | Broken-down-time formatting / parsing (#1650) |
| `strflocaltime(fmt)`                                 | `strftime` in the local zone (#3046)          |
| `format(name)`                                       | `@name` chosen at run time (#3046)            |
| `input_filename`                                     | File the current input came from (#3046)      |
| `get_search_list`, `get_jq_origin`, `get_prog_origin` | Module path / binary / program dirs (#3046)   |
| `gmtime`, `localtime`, `mktime`                      | jq's date functions (#1907)                   |
| `todate`, `fromdate`                                 | ISO 8601 shortcuts (#1907)                    |
| `todateiso8601`, `fromdateiso8601`                   | ISO 8601, fixed format (#1907)                |
| `add`                                                | Sum of an array/stream (#1714)                |
| `any(f)`, `all(f)`, `any(g; c)`, `all(g; c)`         | Predicate forms of `any`/`all` (#2005)        |
| `min_by(f)`, `max_by(f)`                             | Extremum by a key function (#1714)            |
| `implode`                                            | Codepoint array to string (#1714)             |
| `INDEX(idx_expr)`, `INDEX(stream; idx_expr)`         | Build an object keyed by an index expr (#1714)|
| `JOIN(idx; idx_expr)` and its 3/4-argument forms     | Join a stream against an `INDEX` (#3046)      |
| `walk(f)`                                            | Recursively transform every node (#1714)      |
| `reduce`, `foreach`                                  | Fold keywords (#2065, #2447, #2605)           |
| `. as {a: $v}`, `. as [$a]`                          | Destructuring patterns in `as` (#5433)        |
| `env` (no name), `@text`, `@html`                    | Whole env / `@text`, `@html` (#5444)          |
| `error` (no message), `explode` (no argument)        | jq's zero-argument forms; yq has `error(msg)` and `explode(f)` (#9061) |
| `floor`, `ceil`, `round`, `sqrt`, `fabs`             | Basic math functions (#1714; past `i64` range now a `Float`, not saturated, #2937) |
| `abs`, `trunc`                                       | Absolute value / truncate to integer (#1885)  |
| `log`, `log2`, `log10`                               | Logarithms (#1714)                            |
| `exp`, `exp2`, `exp10`                               | Exponentials (#1714)                          |
| `sinh`, `cosh`, `tanh`                               | Hyperbolic trig functions (#1714)             |
| `atan2(y; x)`                                        | Two-argument arctangent (#1714)               |
| `asin`, `acos`, `atan`                               | Inverse trig functions (#1837)                |
| `sin`, `cos`, `tan`                                  | Trig functions (#1837)                        |
| `asinh`, `acosh`, `atanh`                            | Inverse hyperbolic trig functions (#1837)     |
| `cbrt`, `erf`, `erfc`, `expm1`, `log1p`, `gamma`, `lgamma`, `tgamma`, `lgamma_r`, `j0`, `j1`, `y0`, `y1`, `frexp`, `modf`, `logb`, `rint`, `nearbyint`, `significand`, `pow10` | The rest of jq's unary libm surface (#3042)   |
| `copysign`, `drem`, `fdim`, `fmax`, `fmin`, `fmod`, `hypot`, `jn`, `ldexp`, `nextafter`, `nexttoward`, `remainder`, `scalb`, `scalbln`, `yn` (2-arg), `fma` (3-arg) | jq's two- and three-argument libm builtins (#3042) |
| `skip(n; f)`                                         | Drop the first `n` outputs of `f` (#1882)     |
| `ascii_downcase`, `ascii_upcase`                     | jq's spellings of `downcase`/`upcase` (#2462) |
| `if`/`then`/`elif`/`else`/`end`, `try`, `try`/`catch` | Conditionals and error handling (#4808)       |
| `def name: body;`, `label $out`, `break $out`        | Function definitions, labelled break (#4808)  |
| `while(c; f)`, `until(c; f)`, `repeat(f)`            | Loop generators (#4808)                       |
| `recurse`, `recurse(f)`, `recurse(f; cond)`, `recurse_down` | Recursive descent; yq has `..` (#4808)        |
| `/=`, `%=`, `//=`                                    | Compound assignments (operators, not builtins; #6981) |
| `empty`, `halt`, `halt_error`, `halt_error(n)`, `stderr` | No output / exit / stderr (#4808)             |
| `values`, `nulls`, `booleans`, `numbers`, `strings`, `arrays`, `objects`, `iterables`, `scalars`, `normals`, `finites` | Type selectors; yq has `select(tag == ...)` (#4808) |
| `isnull`, `isboolean`, `isnumber`, `isstring`, `isarray`, `isobject`, `isvalid(f)` | Type tests (#4808)                            |
| `in(obj)`                                            | Key membership (#4808)                        |
| `keys_unsorted`                                      | Document-order keys; yq's `keys` already is (#4808) |
| `ltrim`, `rtrim`, `utf8bytelength`                   | Trim / byte length (#4808)                    |
| `toboolean`, `tojsonstream`, `fromjsonstream`, `builtins`, `modulemeta` | Remaining jq-only names (#4808)               |

The flag also reaches the text `eval(...)` runs (#7012): `eval("paths")` is a parse error by
default and runs with the flag.

jq's `$ENV` and `$ARGS` are not rejected, since yq lexes any `$name`, but yq has neither, so by
default each is an unbound variable name and reads as nothing, as `$foo` does (`[$ENV] | length` is
`0`, #7616).
With the flag they are jq's environment object and `{named, positional}` object.
jq's `$__loc__` is the same (#7997): by default it is a name a program can bind (`1 as $__loc__ | $__loc__` is `1`), and with the flag it is jq's `{file, line}` object wherever no binding of the name reaches.

The flag also enables jq's generic postfix `?` after an expression such as
`length?` or `(.x)?` (#3378). Default yq accepts optional navigation on
fields and brackets (`.x?`, `.[0]?`), as in real yq. `.?` is optional access
to the empty field name.

```bash
echo '{}' | succinctly yq 'paths'
# Error: parse error: ... "paths" is not part of yq's syntax; pass --jq-extensions ...

echo '{"a":1}' | succinctly yq --jq-extensions -o=json 'paths'
# ["a"]
```

Real yq's own extensions (`sub`, `split`, the merge-flag suffixes on `*`/`*=`,
date/time and format encoders above) are unaffected — they're already yq
surface, not part of this gate. `leaf_paths` is a succinctly-only invention
modeled on a jq community recipe (real jq itself rejects it too, see the
[jq Language Reference](jq-language.md#succinctly-extensions)); it's grouped
here because, from `succinctly yq`'s syntax-surface point of view, it's the
same kind of thing as the rest of this table — extra, off by default.

---

## CLI Options

### Input Options

| Flag                  | Description                                                    |
|-----------------------|----------------------------------------------------------------|
| `-n, --null-input`    | Don't read input; use null                                     |
| `-p, --input-format`  | Input format: `auto`, `yaml`, `json`, `props`, `csv`, `tsv`, `ini`, `kyaml`, `xml`, `toml`, `base64`, `uri` |
| `-s, --slurp`         | Read all inputs into array                                     |
| `-R, --raw-input`     | Read lines as strings instead of YAML                          |
| `--doc N`             | Select Nth document (0-indexed)                                |
| `--eval-all`, `--ea`  | Combine docs/files into one eval context (below)               |
| `--front-matter MODE` | Extract/process YAML front matter (below)                      |
| `--jq-extensions`     | Accept jq-only builtins and generic postfix `?` (above)        |

### Output Options

| Flag                  | Description                                   |
|-----------------------|-----------------------------------------------|
| `-r, --unwrapScalar[=BOOL]` | Output raw strings without quotes (default: true for YAML and props output, false for the rest) |
| `-I, --indent N`      | Indent level (0 = compact for JSON, 4 spaces for YAML, #2606) |
| `-o, --output-format` | Output format: `auto` (default), `yaml`, `json`, `props`, `shell`, `csv`, `tsv`, `base64`, `uri`, `lua`, `ini`, `toml`, `kyaml`, `xml`, `hcl` |
| `-i, --inplace`       | Update file in place                          |
| `-0, --nul-output`    | Use NUL separator instead of newline          |
| `--no-doc`            | Omit document separators (`---`)              |
| `--tab`               | Use tabs for indentation (write-only — see [Known Limitations](#known-limitations)) |
| `--split-exp EXPR`    | Split output into one file per result (below) |
| `--split-exp-file F`  | `--split-exp` with the expression read from `F` (#7025) |
| `--expression EXPR`   | The filter, so every positional is an input file (#7025) |
| `-f, --front-matter M` | `extract` or `process` a `---`-fenced header (below) |
| `--security-disable-env-ops` | Refuse `env()`, `strenv()` and `envsubst` (#7025) |
| `--security-disable-file-ops` | Refuse `load()`, `load_str()` and `load_base64()` (#7025) |
| `--security-enable-system-operator` | Let `system(cmd)` and `system(cmd; args)` run a program (#7025) |
| `-v, --verbose`       | Accepted; no debug log is written (#7025)     |
| `-c, --yaml-compact-seq-indent[=BOOL]` | A block sequence under a key is two columns left of the default (`-I 2`: at the key's column); the run takes the comment-keeping emitter (#7025) |
| `--yaml-fix-merge-anchor-to-spec[=BOOL]` | Read `<<` by the YAML spec: an own key beats a merged one, the earlier-listed source wins (#7025) |
| `--debug-node-info[=BOOL]` | Print each result's node (kind, style, tag, comments, value, line, column) instead of the result (#7025) |
| `--string-interpolation[=BOOL]` | `=false` keeps `\(` in a string literal as text (default true, #7025) |
| `--header-preprocess[=BOOL]` | `=false` reads a YAML input with no header: leading comments are the first node's head comment, a first `---` is not echoed (default true, #7025) |
| `-S, --sort-keys`     | Sort mapping keys in output (succinctly extension — real yq has no such flag) |

### `--front-matter`

**Real yq surface, not a succinctly invention** — same correction as [Cross-File Operations](#cross-file-operations) above; `yq --help` lists `-f, --front-matter`.

Real yq can operate on YAML embedded as front matter inside another file (e.g. Markdown with a `---`-delimited YAML header). `--front-matter extract` evaluates the expression against just the front matter and discards the trailing content; `--front-matter process` re-emits the transformed front matter (re-fenced) followed by the original trailing content, unchanged.

```bash
# Extract: read only the front matter
succinctly yq --front-matter extract '.title' post.md

# Process: rewrite the front matter in place, body untouched
succinctly yq --front-matter process --inplace '.tags += ["new"]' post.md
```

`--front-matter` is incompatible with `--doc`, `--null-input`, `--raw-input`, `--eval-all`, and an explicit `--input-format json`, `props`, `csv`, `tsv`, `ini`, `toml`, `base64` or `uri` (front matter is YAML by definition); `--front-matter=process` is incompatible with `--slurp` (a slurped array can't reattach a body per input file) and takes any output format, so `-o=json` prints the results as JSON ahead of the body; `--front-matter=extract` is incompatible with `--inplace` (it captures no body to reattach, so `-i` would discard everything after the closing fence). Position builtins (`at_offset`/`at_position`/`line`/`column`) resolve against the extracted YAML block's own coordinates, not the original file (see [Known Limitations](#known-limitations)).

### `--split-exp`

**Real yq surface, not a succinctly invention** — same correction as [Cross-File Operations](#cross-file-operations) above; `yq --help` lists `-s, --split-exp` (the long-only spelling below is a separate, deliberate divergence, not the extension question).

Splits output into one file per result instead of printing to stdout, named by evaluating `EXPR` against that result (`.` is the result; `$index` is its zero-based output index across the whole run; `--arg`/`--argjson` values are also available, and `$ARGS` under `--jq-extensions`, same as the main filter).

```bash
# One file per array element, named by index
succinctly yq --split-exp '"out_" + ($index|tostring) + ".yml"' '.[]' data.yaml

# Named by a field of the result itself
succinctly yq --split-exp '.name + ".yml"' '.[]' data.yaml
```

A name that has no extension gets the output format's: `.json` for `-o=json`, `.properties` for `-o=props` and `.yml` for every other format, `-o=xml`, `-o=toml`, `-o=lua` and `-o=csv` included, as yq v4.53.3 does (#7028). "Has an extension" is yq's own test, a `.` followed by one or more ASCII letters or digits at the very end of the name, so `x.txt`, `x.1`, `x.tar.gz` and `x.YML` are kept, while `x.`, `x.a-b` and `x.é` get one (`x..yml`, `x.a-b.yml`). The format is the one the run resolves to: JSON input read without `-o` writes `.json` files, `-p=json` without `-o` and stdin write `.yml`.

**Deliberately long-only**, unlike real yq's `-s`/`--split-exp`: succinctly's `-s` is already `--slurp`. The name is the first value the expression produces, as yq reads it (#7029): a string as it is, and a number, boolean or `null` as it prints (`.a` over `a: 1` writes `1.yml`, a source `0x10` writes `0x10.yml`). A mapping, a sequence or no value at all is an empty name, so the file is `.yml`; later values are ignored; none of these is an error, as in yq. The directories a name needs are created with mode `0750` (less the umask), and a path component that exists and is not a directory is an error. A duplicate filename overwrites with a warning. With `--eval-all` each result of the one evaluation has its own file, as with yq's `ea -s` (#9399). Incompatible with `--slurp`, `--inplace`, and `--front-matter`; `--raw-input` is not yet supported.

### Variables

| Flag                      | Description                          |
|---------------------------|--------------------------------------|
| `--arg NAME VALUE`        | Set $NAME to string VALUE            |
| `--argjson NAME JSON`     | Set $NAME to JSON VALUE              |

---

## Multi-Document Behavior

| Input       | Flag        | Behavior                           |
|-------------|-------------|------------------------------------|
| Single doc  | (none)      | Process document                   |
| Multi doc   | (none)      | Process all documents              |
| Multi doc   | `--slurp`   | All documents as array             |
| Multi doc   | `--doc N`   | Select Nth document only           |
| Multi doc   | `--no-doc`  | No `---` separators in output      |

---

## YamlCursor API (Programmatic Access)

For direct Rust API access, `YamlCursor` provides metadata methods:

```rust
cursor.anchor()   // Option<&str> - anchor name
cursor.alias()    // Option<&str> - referenced anchor for alias nodes
cursor.is_alias() // bool - check if node is an alias
cursor.style()    // &'static str - "double", "single", "literal", "folded", "flow", ""
cursor.tag()      // &'static str - inferred YAML type tag
cursor.kind()     // &'static str - "scalar", "seq", "map", "alias"
cursor.line()     // usize - 1-based line number
cursor.column()   // usize - 1-based column number
```

---

## Known Limitations

See [yq Remaining Work](../plan/yq-remaining.md) for the yq operators, encoders and flags not yet supported.

### Intentionally Not Implemented

1. **XML/TOML input/output** - Out of scope (separate tools)
2. **Comment preservation** - trailing (`# c`) comments, anchors, style and standalone head/foot comment lines all survive every YAML route now (the streaming route, `-P`, and a write like `.a = 5`/`del(.b)` -- #2795 PR A/B); `--header-preprocess=false` reads the input with no header (#7025), and the DOM route's verbatim header reproduction has known gaps -- see [limitations.md](../compliance/yq/limitations.md)
3. **Schema validation** - Separate tool concern

### Partial Implementation Notes

1. **`line`/`column` in complex expressions** - Work best with direct cursor access; may return 0 after DOM conversion. An `as` binding is no longer one of the operations that loses them (see note 8)
2. **Anchor metadata** - Available at cursor level; may be lost after complex jq operations. An `as` binding is no longer one of them (`.b as $x | $x` on `b: &anc [1, 2]` prints `&anc [1, 2]`, as real yq does — see note 8)
3. **`file_index`/`key`/`document_index` in complex expressions** - Resolve through `.`/`.[]`/`.field` navigation, comparisons, `select(...)`, `map(...)`, `if/then/else`, `try/catch`, comma, `label`, array literals (`[...]`, since #1302 gave `Expr::Array` its own path-context recursion), and user-defined functions; still return `0` inside object literals (`{...}`) or `any`/`all`
4. **`--slurp`/`--eval-all` output has no comments** - both combine documents through the `OwnedValue` DOM (which carries no comment data) before evaluating, unlike the default per-document path
5. **`--front-matter` position builtins use the extracted block's own coordinates** - `at_offset`, `at_position`, `line`, and `column` resolve against the extracted YAML slice, not the original file; a reported `line`/`column` is offset from the file's real line/column by the front-matter header's length
6. **`--tab` output does not round-trip** - succinctly's own YAML reader (like the wider YAML 1.1/1.2 spec) forbids tab characters in indentation, so any nested `--tab` YAML output cannot be read back by `succinctly yq` itself, or by other spec-strict YAML parsers. Real yq v4.53.3 has no `--tab` flag at all (confirmed live: `unknown flag: --tab`), so this is a succinctly-only extension with no round-trip oracle to satisfy — it is write-only by design (#1684)
7. **`type`/`tag` on an alias occurrence through a constructed array/object lose the alias distinction** (#2516) - real yq's `type`/`tag` answer `""` for an alias node (`*name`) rather than dereferencing to its target's tag, and succinctly matches that for a direct cursor-forwarded read (`.y | type`, `(.x, .y) | type`). Once the read goes through array/object *construction* (`[.x, .y] | map(type)`), succinctly's own construction step resets cursor/position context for its elements (the same reset `key`/`path` already get inside `{...}`/`[...]`, see note 3 above) before `type` ever runs, so the alias distinction is lost there and `type` answers the (dereferenced) tag instead of `""`. Real yq's own answer for that exact constructed shape happens to already be `""` for the alias element, so this specific combination is a residual divergence — captured in `tests/yq_cli_tests.rs`'s `test_yaml_explicit_tag_resolves_through_alias_903`
8. **A variable bound from an absent key, and an alias binding's flow style** (#2072) - an `as`-bound variable stands at the node it was bound from since #2072, so `key`/`path`/`parent`/`parent(n)`/`file_index`/`document_index`/`line`/`column` and YAML anchor and style marks all answer through `$x` as they do without the binding. Two residues remain. Real yq's `as` binds a candidate *list*, and a key lookup that finds nothing contributes no candidate, so the body is skipped entirely (`.c | (.a as $x | $x)` prints nothing on `a: {b: 1}` / `c: {b: 1}`); succinctly's value model has no absent-versus-null distinction to bind, so it prints `null` and `| path` answers `["c","a"]` — the same path the unbound `.c | .a | path` answers in both tools. And a binding whose source is an *alias* resolves to the alias node, whose own style mark is not the anchor node's, so `.c as $x | $x` on `c: *anc` re-emits the value in block style where `.c` alone keeps the anchor's flow style. Both are recorded in [docs/compliance/yq/limitations.md](../compliance/yq/limitations.md) and captured in `tests/yq_cli_tests.rs`'s `test_bound_variable_carries_node_identity_2072`
9. **Merge keys** (`<<: *alias`) - Read the way yq v4.53.3 reads them by default: a value read splices the merged mapping in, and `explode(.)` expands it. Under yq's `--yaml-fix-merge-anchor-to-spec` an own key beats a merged one wherever the `<<` is written and the earlier-listed source of `<<: [*a, *b]` wins (#7025). Where key lists (`keys`, `length`, `has`, #3556), writes and the encoders differ from yq is recorded in [limitations.md](../compliance/yq/limitations.md)

---

## Examples

### Kubernetes Manifest Processing

```bash
# Get all container images
succinctly yq '.spec.template.spec.containers[].image' deployment.yaml

# Filter deployments by label
succinctly yq 'select(.metadata.labels.app == "web")' *.yaml

# Update image tag
succinctly yq '.spec.template.spec.containers[0].image = "nginx:1.25"' -i deployment.yaml

# Get all resource requests
succinctly yq '.spec.template.spec.containers[] | {"name": .name, "cpu": .resources.requests.cpu}' deployment.yaml
```

### GitHub Actions Workflow

```bash
# List all job names
succinctly yq '.jobs | keys' .github/workflows/ci.yml

# Get all uses: actions
succinctly yq '.jobs[].steps[].uses | select(. != null)' .github/workflows/ci.yml

# Find steps with specific action
succinctly yq '.jobs[].steps[] | select(.uses | startswith("actions/checkout"))' .github/workflows/ci.yml
```

### Docker Compose

```bash
# List all service names
succinctly yq '.services | keys' docker-compose.yml

# Get all exposed ports
succinctly yq '.services[].ports[]' docker-compose.yml

# Find services with specific image
succinctly yq '.services | to_entries[] | select(.value.image | contains("postgres"))' docker-compose.yml
```

---

## Changelog

| Date       | Change                                                                  |
|------------|-------------------------------------------------------------------------|
| 2026-01-20 | Initial yq implementation complete                                      |
| 2026-01-20 | Added date/time extensions: `from_unix`, `to_unix`, `tz`                |
| 2026-01-20 | Added `@yaml`, `@props` format encoders                                 |
| 2026-01-20 | Added `load(file)` operator                                             |
| 2026-01-20 | Added `split_doc` operator                                              |
| 2026-01-20 | Added multi-document support with `--doc N`                             |
| 2026-01-24 | Document created from plan/yq.md                                        |
| 2026-08-10 | Added `--front-matter`, `--split-exp`, `--eval-all`/`file_index` (#715) |
