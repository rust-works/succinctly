//! #5836: yq's string builtins refuse an input whose tag is not `!!str`, naming the tag in each
//! builtin's own words, and `tag` reads a plain date as `!!timestamp` and a plain `<<` as
//! `!!merge`. A custom tag reads as its value's own type (`!foo x` is a string, `!foo 5` is
//! refused as `!foo`). Every row is `printf 'a: DOC\n' | yq '.a | FILTER'` from yq v4.53.3:
//! stdout, and stderr for a refusal (exit 1). `@sh` on a string is pinned by `i5837.rs`. The last test
//! (`UNWRAP_ROWS`) is the encoder rule of this issue's 2026-11-18 slice: a top-level string of `@yaml` and
//! `to_yaml` is its own text.

use anyhow::Result;

use crate::{run_yq_stdin, run_yq_stdin_with_stderr};

/// (document value, filter, stdout, stderr)
const ROWS: &[(&str, &str, &str, &str)] = &[
    ("5", "split(\",\")", "", "Error: cannot split !!int, can only split strings"),
    ("5", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!int, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("5", "test(\"x\")", "", "Error: cannot match with !!int, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("5", "match(\"x\")", "", "Error: cannot match with !!int, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("5", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!int, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("5", "upcase", "", "Error: cannot change case with !!int, can only operate on strings."),
    ("5", "downcase", "", "Error: cannot change case with !!int, can only operate on strings."),
    ("5", "trim", "", "Error: cannot trim !!int, can only operate on strings."),
    ("5", "@base64", "", "Error: cannot encode !!int as base64, can only operate on strings"),
    ("5", "@uri", "", "Error: cannot encode !!int as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("5", "@sh", "", "Error: cannot encode !!int as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("5", "tag", "!!int\n", ""),
    ("true", "split(\",\")", "", "Error: cannot split !!bool, can only split strings"),
    ("true", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!bool, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("true", "test(\"x\")", "", "Error: cannot match with !!bool, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("true", "match(\"x\")", "", "Error: cannot match with !!bool, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("true", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!bool, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("true", "upcase", "", "Error: cannot change case with !!bool, can only operate on strings."),
    ("true", "downcase", "", "Error: cannot change case with !!bool, can only operate on strings."),
    ("true", "trim", "", "Error: cannot trim !!bool, can only operate on strings."),
    ("true", "@base64", "", "Error: cannot encode !!bool as base64, can only operate on strings"),
    ("true", "@uri", "", "Error: cannot encode !!bool as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("true", "@sh", "", "Error: cannot encode !!bool as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("true", "tag", "!!bool\n", ""),
    ("null", "split(\",\")", "", ""),
    ("null", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!null, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("null", "test(\"x\")", "", "Error: cannot match with !!null, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("null", "match(\"x\")", "", "Error: cannot match with !!null, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("null", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!null, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("null", "upcase", "", "Error: cannot change case with !!null, can only operate on strings."),
    ("null", "downcase", "", "Error: cannot change case with !!null, can only operate on strings."),
    ("null", "trim", "", "Error: cannot trim !!null, can only operate on strings."),
    ("null", "@base64", "", "Error: cannot encode !!null as base64, can only operate on strings"),
    ("null", "@uri", "", "Error: cannot encode !!null as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("null", "@sh", "", "Error: cannot encode !!null as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("null", "tag", "!!null\n", ""),
    ("[1]", "split(\",\")", "", "Error: cannot split !!seq, can only split strings"),
    ("[1]", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!seq, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("[1]", "test(\"x\")", "", "Error: cannot match with !!seq, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("[1]", "match(\"x\")", "", "Error: cannot match with !!seq, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("[1]", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!seq, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("[1]", "upcase", "", "Error: cannot change case with !!seq, can only operate on strings."),
    ("[1]", "downcase", "", "Error: cannot change case with !!seq, can only operate on strings."),
    ("[1]", "trim", "", "Error: cannot trim !!seq, can only operate on strings."),
    ("[1]", "@base64", "", "Error: cannot encode !!seq as base64, can only operate on strings"),
    ("[1]", "@uri", "", "Error: cannot encode !!seq as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("[1]", "@sh", "", "Error: cannot encode !!seq as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("[1]", "tag", "!!seq\n", ""),
    ("{x: 1}", "split(\",\")", "", "Error: cannot split !!map, can only split strings"),
    ("{x: 1}", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!map, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("{x: 1}", "test(\"x\")", "", "Error: cannot match with !!map, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("{x: 1}", "match(\"x\")", "", "Error: cannot match with !!map, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("{x: 1}", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!map, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("{x: 1}", "upcase", "", "Error: cannot change case with !!map, can only operate on strings."),
    ("{x: 1}", "downcase", "", "Error: cannot change case with !!map, can only operate on strings."),
    ("{x: 1}", "trim", "", "Error: cannot trim !!map, can only operate on strings."),
    ("{x: 1}", "@base64", "", "Error: cannot encode !!map as base64, can only operate on strings"),
    ("{x: 1}", "@uri", "", "Error: cannot encode !!map as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("{x: 1}", "@sh", "", "Error: cannot encode !!map as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("{x: 1}", "tag", "!!map\n", ""),
    ("<<", "split(\",\")", "", "Error: cannot split !!merge, can only split strings"),
    ("<<", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!merge, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("<<", "test(\"x\")", "", "Error: cannot match with !!merge, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("<<", "match(\"x\")", "", "Error: cannot match with !!merge, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("<<", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!merge, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("<<", "upcase", "", "Error: cannot change case with !!merge, can only operate on strings."),
    ("<<", "downcase", "", "Error: cannot change case with !!merge, can only operate on strings."),
    ("<<", "trim", "", "Error: cannot trim !!merge, can only operate on strings."),
    ("<<", "@base64", "", "Error: cannot encode !!merge as base64, can only operate on strings"),
    ("<<", "@uri", "", "Error: cannot encode !!merge as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("<<", "@sh", "", "Error: cannot encode !!merge as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("<<", "tag", "!!merge\n", ""),
    ("!!binary aGk=", "split(\",\")", "", "Error: cannot split !!binary, can only split strings"),
    ("!!binary aGk=", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!binary, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!!binary aGk=", "test(\"x\")", "", "Error: cannot match with !!binary, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!!binary aGk=", "match(\"x\")", "", "Error: cannot match with !!binary, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!!binary aGk=", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!binary, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!!binary aGk=", "upcase", "", "Error: cannot change case with !!binary, can only operate on strings."),
    ("!!binary aGk=", "downcase", "", "Error: cannot change case with !!binary, can only operate on strings."),
    ("!!binary aGk=", "trim", "", "Error: cannot trim !!binary, can only operate on strings."),
    ("!!binary aGk=", "@base64", "", "Error: cannot encode !!binary as base64, can only operate on strings"),
    ("!!binary aGk=", "@uri", "", "Error: cannot encode !!binary as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("!!binary aGk=", "@sh", "", "Error: cannot encode !!binary as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("!!binary aGk=", "tag", "!!binary\n", ""),
    ("!foo x", "split(\",\")", "- x\n", ""),
    ("!foo x", "sub(\"x\";\"y\")", "y\n", ""),
    ("!foo x", "test(\"x\")", "true\n", ""),
    ("!foo x", "match(\"x\")", "string: x\noffset: 0\nlength: 1\ncaptures: []\n", ""),
    ("!foo x", "capture(\"(?P<a>x)\")", "a: x\n", ""),
    ("!foo x", "upcase", "X\n", ""),
    ("!foo x", "downcase", "x\n", ""),
    ("!foo x", "trim", "x\n", ""),
    ("!foo x", "@base64", "eA==\n", ""),
    ("!foo x", "@uri", "x\n", ""),
    ("!foo x", "tag", "!foo\n", ""),
    ("!foo 5", "split(\",\")", "", "Error: cannot split !foo, can only split strings"),
    ("!foo 5", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !foo, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!foo 5", "test(\"x\")", "", "Error: cannot match with !foo, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!foo 5", "match(\"x\")", "", "Error: cannot match with !foo, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!foo 5", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !foo, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!foo 5", "upcase", "", "Error: cannot change case with !foo, can only operate on strings."),
    ("!foo 5", "downcase", "", "Error: cannot change case with !foo, can only operate on strings."),
    ("!foo 5", "trim", "", "Error: cannot trim !foo, can only operate on strings."),
    ("!foo 5", "@base64", "", "Error: cannot encode !foo as base64, can only operate on strings"),
    ("!foo 5", "@uri", "", "Error: cannot encode !foo as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("!foo 5", "@sh", "", "Error: cannot encode !foo as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("!foo 5", "tag", "!foo\n", ""),
    ("x", "split(\",\")", "- x\n", ""),
    ("x", "sub(\"x\";\"y\")", "y\n", ""),
    ("x", "test(\"x\")", "true\n", ""),
    ("x", "match(\"x\")", "string: x\noffset: 0\nlength: 1\ncaptures: []\n", ""),
    ("x", "capture(\"(?P<a>x)\")", "a: x\n", ""),
    ("x", "upcase", "X\n", ""),
    ("x", "downcase", "x\n", ""),
    ("x", "trim", "x\n", ""),
    ("x", "@base64", "eA==\n", ""),
    ("x", "@uri", "x\n", ""),
    ("x", "tag", "!!str\n", ""),
    ("\"<<\"", "split(\",\")", "- \"<<\"\n", ""),
    ("\"<<\"", "sub(\"x\";\"y\")", "<<\n", ""),
    ("\"<<\"", "test(\"x\")", "false\n", ""),
    ("\"<<\"", "match(\"x\")", "", ""),
    ("\"<<\"", "capture(\"(?P<a>x)\")", "", ""),
    ("\"<<\"", "upcase", "<<\n", ""),
    ("\"<<\"", "downcase", "<<\n", ""),
    ("\"<<\"", "trim", "<<\n", ""),
    ("\"<<\"", "@base64", "PDw=\n", ""),
    ("\"<<\"", "@uri", "%3C%3C\n", ""),
    ("\"<<\"", "tag", "!!str\n", ""),
    ("2001-12-14", "split(\",\")", "", "Error: cannot split !!timestamp, can only split strings"),
    ("2001-12-14", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!timestamp, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("2001-12-14", "test(\"x\")", "", "Error: cannot match with !!timestamp, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("2001-12-14", "match(\"x\")", "", "Error: cannot match with !!timestamp, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("2001-12-14", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!timestamp, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("2001-12-14", "upcase", "", "Error: cannot change case with !!timestamp, can only operate on strings."),
    ("2001-12-14", "downcase", "", "Error: cannot change case with !!timestamp, can only operate on strings."),
    ("2001-12-14", "trim", "", "Error: cannot trim !!timestamp, can only operate on strings."),
    ("2001-12-14", "@base64", "", "Error: cannot encode !!timestamp as base64, can only operate on strings"),
    ("2001-12-14", "@uri", "", "Error: cannot encode !!timestamp as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("2001-12-14", "@sh", "", "Error: cannot encode !!timestamp as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("2001-12-14", "tag", "!!timestamp\n", ""),
    ("\"2001-12-14\"", "sub(\"x\";\"y\")", "2001-12-14\n", ""),
    ("\"2001-12-14\"", "test(\"x\")", "false\n", ""),
    ("\"2001-12-14\"", "match(\"x\")", "", ""),
    ("\"2001-12-14\"", "capture(\"(?P<a>x)\")", "", ""),
    ("\"2001-12-14\"", "upcase", "2001-12-14\n", ""),
    ("\"2001-12-14\"", "downcase", "2001-12-14\n", ""),
    ("\"2001-12-14\"", "trim", "2001-12-14\n", ""),
    ("\"2001-12-14\"", "@base64", "MjAwMS0xMi0xNA==\n", ""),
    ("\"2001-12-14\"", "@uri", "2001-12-14\n", ""),
    ("\"2001-12-14\"", "tag", "!!str\n", ""),
    ("!<tag:yaml.org,2002:binary> x", "split(\",\")", "", "Error: cannot split !!binary, can only split strings"),
    ("!<tag:yaml.org,2002:binary> x", "sub(\"x\";\"y\")", "", "Error: cannot substitute with !!binary, can only substitute strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!<tag:yaml.org,2002:binary> x", "test(\"x\")", "", "Error: cannot match with !!binary, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!<tag:yaml.org,2002:binary> x", "match(\"x\")", "", "Error: cannot match with !!binary, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!<tag:yaml.org,2002:binary> x", "capture(\"(?P<a>x)\")", "", "Error: cannot match with !!binary, can only match strings. Hint: Most often you'll want to use '|=' over '=' for this operation"),
    ("!<tag:yaml.org,2002:binary> x", "upcase", "", "Error: cannot change case with !!binary, can only operate on strings."),
    ("!<tag:yaml.org,2002:binary> x", "downcase", "", "Error: cannot change case with !!binary, can only operate on strings."),
    ("!<tag:yaml.org,2002:binary> x", "trim", "", "Error: cannot trim !!binary, can only operate on strings."),
    ("!<tag:yaml.org,2002:binary> x", "@base64", "", "Error: cannot encode !!binary as base64, can only operate on strings"),
    ("!<tag:yaml.org,2002:binary> x", "@uri", "", "Error: cannot encode !!binary as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("!<tag:yaml.org,2002:binary> x", "@sh", "", "Error: cannot encode !!binary as URI, can only operate on strings. Please first pipe through another encoding operator to convert the value to a string"),
    ("!<tag:yaml.org,2002:binary> x", "tag", "!!binary\n", ""),
];

#[test]
fn test_string_builtins_refuse_a_non_string_tag_as_yq_5836() -> Result<()> {
    for (doc, filter, want_out, want_err) in ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(&format!(".a | {filter}"), &format!("a: {doc}\n"), &[])?;
        let want_code = i32::from(!want_err.is_empty());
        assert_eq!(
            (stdout.as_str(), stderr.trim(), code),
            (*want_out, *want_err, want_code),
            "a: {doc} | {filter}"
        );
    }
    Ok(())
}

/// A bad pattern or flag is reported before the input's type, as yq checks it first; `split`
/// ignores its pattern and refuses the input.
#[test]
fn test_a_bad_pattern_is_reported_before_the_input_tag_5836() -> Result<()> {
    for (filter, want_err) in [
        ("test(\"(\")", "Error: error parsing regexp: missing closing ): `(`"),
        ("sub(\"(\";\"y\")", "Error: error parsing regexp: missing closing ): `(`"),
        (
            "test(\"x\";\"i\")",
            "Error: 'i' is not a valid option for match. To ignore case, use an expression like match(\"(?i)cat\")",
        ),
        ("split(\"(\")", "Error: cannot split !!int, can only split strings"),
    ] {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, "5\n", &[])?;
        assert_eq!((stdout.as_str(), stderr.trim(), code), ("", want_err, 1), "{filter}");
    }
    // `split` passes a null through.
    let (stdout, stderr, code) = run_yq_stdin_with_stderr("split(\",\")", "null\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("", 0), "{stderr:?}");
    Ok(())
}

/// `tag` and `type` report a verbatim tag as what it spells, a core one in its `!!` form.
#[test]
fn test_tag_of_a_verbatim_tag_is_what_it_spells_5836() -> Result<()> {
    for (doc, want) in [
        ("a: !<tag:yaml.org,2002:str> x\n", "!!str\n"),
        ("a: !<tag:yaml.org,2002:int> \"5\"\n", "!!int\n"),
        (
            "a: !<tag:example.com,2000:x> y\n",
            "tag:example.com,2000:x\n",
        ),
        ("a: !<!foo> z\n", "!foo\n"),
    ] {
        for filter in [".a | tag", ".a | type"] {
            let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
            assert_eq!(
                (stdout.as_str(), code),
                (want, 0),
                "{doc:?} {filter}: {stderr:?}"
            );
        }
    }
    Ok(())
}

/// The arguments yq reads are evaluated on the real input before the type check, so an
/// argument's error or value decides the answer first; `split(a; b)` reads neither argument and
/// `sub(re; r; flags)` only its pattern.
#[test]
fn test_arguments_are_read_from_the_real_input_before_the_refusal_5836() -> Result<()> {
    const HINT: &str = "Hint: Most often you'll want to use '|=' over '=' for this operation";
    let not_matched = format!("Error: cannot match with !!int, can only match strings. {HINT}");
    let not_substituted =
        format!("Error: cannot substitute with !!int, can only substitute strings. {HINT}");
    for (filter, want_err) in [
        (
            "test(\"x\";.)",
            "Error: unrecognised match params '5', please see docs at https://mikefarah.gitbook.io/yq/operators/string-operators",
        ),
        (
            "test(\"x\";tag)",
            "Error: 'i' is not a valid option for match. To ignore case, use an expression like match(\"(?i)cat\")",
        ),
        ("test(error(.))", "Error: 5"),
        ("test(error(tag))", "Error: !!int"),
        ("split(error(\"s\"))", "Error: s"),
        ("split(\"x\";error(\"s\"))", "Error: cannot split !!int, can only split strings"),
        ("sub(\"x\";\"y\";error(\"f\"))", not_substituted.as_str()),
        ("sub(error(\"p\");\"y\";\"g\")", "Error: p"),
        ("sub(\"x\";error(\"r\"))", "Error: r"),
        ("test(\"x\";error(\"f\"))", "Error: f"),
        ("test(\"a\",\"b\")", not_matched.as_str()),
        ("test(error(\"p\");\"g\")", "Error: p"),
        ("match(\"x\";\"g\")", not_matched.as_str()),
        ("capture(\"x\";\"g\")", not_matched.as_str()),
    ] {
        // A document node, which the refusal reads its tag from.
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(&format!(".b | {filter}"), "b: 5\n", &[])?;
        assert_eq!((stdout.as_str(), stderr.trim(), code), ("", want_err, 1), "{filter}");
    }
    Ok(())
}

/// An alias node is left to the builtin, which reads the anchor's value: `FOO` where yq applies it
/// to the alias's name and prints `X` (recorded in `docs/compliance/yq/limitations.md`).
#[test]
fn test_an_alias_node_is_left_to_the_builtin_5836() -> Result<()> {
    let (stdout, stderr, code) =
        run_yq_stdin_with_stderr(".c | upcase", "b: &x foo\nc: *x\n", &[])?;
    assert_eq!((stdout.as_str(), code), ("FOO\n", 0), "{stderr:?}");
    Ok(())
}

/// yq's encoder unwraps a scalar root, so `to_yaml` and `@yaml` of a top-level string are the string's
/// own text where go-yaml would quote it (`"<<" | @yaml` is `<<`, `"1"` is `1`, `"- x"` is `- x`, a string
/// with a line break is its lines); a string inside a collection, and every string under
/// `--unwrapScalar=false` and `-o=json`, is quoted as before. `(document, flags, filter, stdout)`, every
/// row captured from yq v4.53.3.
const UNWRAP_ROWS: &[(&str, &[&str], &str, &str)] = &[
    ("null\n", &[], "\"<<\" | @yaml", "<<\n\n"),
    ("null\n", &[], "\"<<\" | to_yaml", "<<\n\n"),
    ("null\n", &[], "\"<<:\" | @yaml", "<<:\n\n"),
    ("null\n", &[], "\"<<:\" | to_yaml", "<<:\n\n"),
    ("null\n", &[], "\"<< \" | @yaml", "<< \n\n"),
    ("null\n", &[], "\"<< \" | to_yaml", "<< \n\n"),
    ("null\n", &[], "\"- <<\" | @yaml", "- <<\n\n"),
    ("null\n", &[], "\"- <<\" | to_yaml", "- <<\n\n"),
    ("null\n", &[], "\"x <<: y\" | @yaml", "x <<: y\n\n"),
    ("null\n", &[], "\"x <<: y\" | to_yaml", "x <<: y\n\n"),
    ("null\n", &[], "\"1\" | @yaml", "1\n\n"),
    ("null\n", &[], "\"1\" | to_yaml", "1\n\n"),
    ("null\n", &[], "\"1.5\" | @yaml", "1.5\n\n"),
    ("null\n", &[], "\"1.5\" | to_yaml", "1.5\n\n"),
    ("null\n", &[], "\"0x1F\" | @yaml", "0x1F\n\n"),
    ("null\n", &[], "\"0x1F\" | to_yaml", "0x1F\n\n"),
    ("null\n", &[], "\"true\" | @yaml", "true\n\n"),
    ("null\n", &[], "\"true\" | to_yaml", "true\n\n"),
    ("null\n", &[], "\"null\" | @yaml", "null\n\n"),
    ("null\n", &[], "\"null\" | to_yaml", "null\n\n"),
    ("null\n", &[], "\"~\" | @yaml", "~\n\n"),
    ("null\n", &[], "\"~\" | to_yaml", "~\n\n"),
    ("null\n", &[], "\"\" | @yaml", "\n\n"),
    ("null\n", &[], "\"\" | to_yaml", "\n\n"),
    ("null\n", &[], "\"- x\" | @yaml", "- x\n\n"),
    ("null\n", &[], "\"- x\" | to_yaml", "- x\n\n"),
    ("null\n", &[], "\"a: b\" | @yaml", "a: b\n\n"),
    ("null\n", &[], "\"a: b\" | to_yaml", "a: b\n\n"),
    ("null\n", &[], "\"#a\" | @yaml", "#a\n\n"),
    ("null\n", &[], "\"#a\" | to_yaml", "#a\n\n"),
    ("null\n", &[], "\"|\" | @yaml", "|\n\n"),
    ("null\n", &[], "\"|\" | to_yaml", "|\n\n"),
    ("null\n", &[], "\"a\\nb\" | @yaml", "a\nb\n\n"),
    ("null\n", &[], "\"a\\nb\" | to_yaml", "a\nb\n\n"),
    ("null\n", &[], "\"a\\n\" | @yaml", "a\n\n\n"),
    ("null\n", &[], "\"a\\n\" | to_yaml", "a\n\n\n"),
    ("null\n", &[], "\"tab\\there\" | @yaml", "tab\there\n\n"),
    ("null\n", &[], "\"tab\\there\" | to_yaml", "tab\there\n\n"),
    ("null\n", &[], "\"---\" | @yaml", "---\n\n"),
    ("null\n", &[], "\"---\" | to_yaml", "---\n\n"),
    ("null\n", &[], "\"x\" | @yaml", "x\n\n"),
    ("null\n", &[], "\"x\" | to_yaml", "x\n\n"),
    ("null\n", &[], "\"a b\" | @yaml", "a b\n\n"),
    ("null\n", &[], "\"a b\" | to_yaml", "a b\n\n"),
    ("null\n", &[], "\"\\\"a\" | @yaml", "\"a\n\n"),
    ("null\n", &[], "\"\\\"a\" | to_yaml", "\"a\n\n"),
    ("null\n", &[], "\"'a\" | @yaml", "'a\n\n"),
    ("null\n", &[], "\"'a\" | to_yaml", "'a\n\n"),
    ("null\n", &[], "\"12:30:45\" | @yaml", "12:30:45\n\n"),
    ("null\n", &[], "\"12:30:45\" | to_yaml", "12:30:45\n\n"),
    ("null\n", &[], "\"2001-12-14\" | @yaml", "2001-12-14\n\n"),
    ("null\n", &[], "\"2001-12-14\" | to_yaml", "2001-12-14\n\n"),
    ("null\n", &[], "\"<<\" | to_yaml(4)", "<<\n\n"),
    ("null\n", &[], "\"<<\" | . + \"\" | @yaml", "<<\n\n"),
    (
        "null\n",
        &["--unwrapScalar=false"],
        "\"<<\" | @yaml",
        "|\n  \"<<\"\n",
    ),
    (
        "null\n",
        &["-o=json", "-I0"],
        "\"<<\" | @yaml",
        "\"\\\"<<\\\"\\n\"\n",
    ),
    ("null\n", &[], "[\"<<\"] | @yaml", "- \"<<\"\n\n"),
    ("null\n", &[], "{\"k\": \"<<\"} | @yaml", "k: \"<<\"\n\n"),
    ("null\n", &[], "\"1\" | to_yaml(4)", "1\n\n"),
    ("null\n", &[], "\"1\" | . + \"\" | @yaml", "1\n\n"),
    (
        "null\n",
        &["--unwrapScalar=false"],
        "\"1\" | @yaml",
        "|\n  \"1\"\n",
    ),
    (
        "null\n",
        &["-o=json", "-I0"],
        "\"1\" | @yaml",
        "\"\\\"1\\\"\\n\"\n",
    ),
    ("null\n", &[], "[\"1\"] | @yaml", "- \"1\"\n\n"),
    ("null\n", &[], "{\"k\": \"1\"} | @yaml", "k: \"1\"\n\n"),
    ("null\n", &[], "\"- x\" | to_yaml(4)", "- x\n\n"),
    ("null\n", &[], "\"- x\" | . + \"\" | @yaml", "- x\n\n"),
    (
        "null\n",
        &["--unwrapScalar=false"],
        "\"- x\" | @yaml",
        "|\n  '- x'\n",
    ),
    (
        "null\n",
        &["-o=json", "-I0"],
        "\"- x\" | @yaml",
        "\"'- x'\\n\"\n",
    ),
    ("null\n", &[], "[\"- x\"] | @yaml", "- '- x'\n\n"),
    ("null\n", &[], "{\"k\": \"- x\"} | @yaml", "k: '- x'\n\n"),
    ("null\n", &[], "\"a\\nb\" | to_yaml(4)", "a\nb\n\n"),
    ("null\n", &[], "\"a\\nb\" | . + \"\" | @yaml", "a\nb\n\n"),
    ("a: \"<<\"\n", &[], ".a | @yaml", "<<\n\n"),
    ("a: '<<'\n", &[], ".a | to_yaml", "<<\n\n"),
    ("a: <<\n", &[], ".a | @yaml", "<<\n\n"),
    ("a: !!str <<\n", &[], ".a | @yaml", "<<\n\n"),
    ("a: \"1\"\nb: x\n", &[], ".a | @yaml", "1\n\n"),
    ("a: \"1\"\nb: x\n", &[], ". | @yaml", "a: \"1\"\nb: x\n\n"),
    ("a: \"1\"\n", &[], "[.a] | @yaml", "- \"1\"\n\n"),
    ("a: \"- x\"\n", &[], ".a | to_yaml", "- x\n\n"),
    ("a: |\n  l1\n  l2\n", &[], ".a | @yaml", "l1\nl2\n\n\n"),
    ("a: \"<<\"\n", &[], ".a | @yaml | length", "3\n"),
];

#[test]
fn a_top_level_string_is_written_as_its_own_text_by_yaml_5836() -> Result<()> {
    for &(doc, flags, filter, want) in UNWRAP_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{filter} {flags:?} on {doc:?}"
        );
    }
    Ok(())
}

/// The same over document nodes: an alias node stays `*name` (the unwrapped root is the alias node),
/// and an anchored, tagged, commented or block-scalar string is its own text.
const UNWRAP_NODE_ROWS: &[(&str, &[&str], &str, &str)] = &[
    ("a: &x q\nb: *x\n", &[], ".b | @yaml", "*x\n\n"),
    ("a: &x q\nb: *x\n", &[], ".b | to_yaml", "*x\n\n"),
    ("a: &x q\nb: *x\n", &[], ".b | to_yaml(4)", "*x\n\n"),
    ("a: &x q\nb: *x\n", &[], ".a | @yaml", "q\n\n"),
    ("a: &x \"1\"\nb: *x\n", &[], ".b | @yaml", "*x\n\n"),
    ("a: &x \"1\"\nb: *x\n", &[], ".b | to_yaml", "*x\n\n"),
    ("a: &x \"1\"\nb: *x\n", &[], ".b | to_yaml(4)", "*x\n\n"),
    ("a: &x \"1\"\nb: *x\n", &[], ".a | @yaml", "1\n\n"),
    ("a: &x <<\nb: *x\n", &[], ".b | @yaml", "*x\n\n"),
    ("a: &x <<\nb: *x\n", &[], ".b | to_yaml", "*x\n\n"),
    ("a: &x <<\nb: *x\n", &[], ".b | to_yaml(4)", "*x\n\n"),
    ("a: &x <<\nb: *x\n", &[], ".a | @yaml", "<<\n\n"),
    ("a: &x |\n  l1\nb: *x\n", &[], ".b | @yaml", "*x\n\n"),
    ("a: &x |\n  l1\nb: *x\n", &[], ".b | to_yaml", "*x\n\n"),
    ("a: &x |\n  l1\nb: *x\n", &[], ".b | to_yaml(4)", "*x\n\n"),
    ("a: &x |\n  l1\nb: *x\n", &[], ".a | @yaml", "l1\n\n\n"),
    ("a: &x q # c\nb: *x\n", &[], ".b | @yaml", "*x\n\n"),
    ("a: &x q # c\nb: *x\n", &[], ".b | to_yaml", "*x\n\n"),
    ("a: &x q # c\nb: *x\n", &[], ".b | to_yaml(4)", "*x\n\n"),
    ("a: &x q # c\nb: *x\n", &[], ".a | @yaml", "q\n\n"),
    ("a: !!str q\n", &[], ".a | @yaml", "q\n\n"),
    ("a: q # c\n", &[], ".a | to_yaml", "q\n\n"),
    ("a: !foo q\n", &[], ".a | @yaml", "q\n\n"),
    ("a: |\n  l1\n  l2\n", &[], ".a | @yaml", "l1\nl2\n\n\n"),
    ("a: >\n  l1\n  l2\n", &[], ".a | to_yaml", "l1 l2\n\n\n"),
    (
        "a: &x \"1\"\nb: x\n",
        &[],
        ". | @yaml",
        "a: &x \"1\"\nb: x\n\n",
    ),
];

#[test]
fn an_alias_node_stays_an_alias_and_other_string_nodes_are_their_text_5836() -> Result<()> {
    for &(doc, flags, filter, want) in UNWRAP_NODE_ROWS {
        let (out, code) = run_yq_stdin(filter, doc, flags)?;
        assert_eq!(
            (out.as_str(), code),
            (want, 0),
            "{filter} {flags:?} on {doc:?}"
        );
    }
    Ok(())
}

/// (filter, stdout under `-n -o=json -I=0`), each from yq v4.53.3: a string with a line break inside
/// a collection, or at the root while scalars stay wrapped, is a block scalar where go-yaml allows one.
const BLOCK_ROWS: &[(&str, &str)] = &[
    (r#""a\nb" | to_yaml(10)"#, r#""|-\n  a\n  b\n""#),
    (
        r#"{"k": ["a\nb"]} | to_yaml(10)"#,
        r#""k:\n  - |-\n    a\n    b\n""#,
    ),
    (r#"["a\nb"] | @yaml"#, r#""- |-\n  a\n  b\n""#),
    (r#"{"k": "a\nb"} | to_yaml"#, r#""k: |-\n  a\n  b\n""#),
    (r#"[["a\nb\n"]] | @yaml"#, r#""- - |\n    a\n    b\n""#),
    (
        r#"{"k": ["a\n\n"], "z": 1} | @yaml"#,
        r#""k:\n  - |+\n    a\n\nz: 1\n""#,
    ),
    (
        r#"[{"j": "p\nq", "k": "r\ns"}] | to_yaml"#,
        r#""- j: |-\n    p\n    q\n  k: |-\n    r\n    s\n""#,
    ),
    (r#"[" a\nb"] | to_yaml"#, r#""- |2-\n   a\n  b\n""#),
    (r#"["a \nb"] | @yaml"#, r#""- \"a \\nb\"\n""#),
    (r#"["a\rb"] | @yaml"#, r#""- \"a\\rb\"\n""#),
    (r#"["a\nb"] | to_yaml(4)"#, r#""- |-\n  a\n  b\n""#),
    (
        r#"{"k": {"j": "a\nb"}} | to_yaml(4)"#,
        r#""k:\n    j: |-\n        a\n        b\n""#,
    ),
    (r#"["a\nb"] | tostring"#, r#""- |-\n  a\n  b""#),
    (r#"["a\n\n"] | tostring"#, r#""- |+\n  a""#),
    (r#""a\nb" | @yaml"#, r#""|-\n  a\n  b\n""#),
    (r#""a\nb" | to_yaml(4)"#, r#""|-\n    a\n    b\n""#),
    (
        r#"["a\nb"] | @yaml | @yaml"#,
        r#""|\n  - |-\n    a\n    b\n""#,
    ),
];

#[test]
fn the_encoder_writes_a_string_with_a_line_break_as_a_block_scalar_5836() -> Result<()> {
    for (filter, out) in BLOCK_ROWS {
        let (stdout, stderr, code) =
            run_yq_stdin_with_stderr(filter, "", &["-n", "-o=json", "-I=0"])?;
        assert_eq!(
            (stdout.trim_end_matches('\n'), stderr.as_str(), code),
            (*out, "", 0),
            "{filter}"
        );
    }
    Ok(())
}
