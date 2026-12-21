//! #9489: a mapping key's head comment (as before an XML root element, #9405, or at the top of a
//! YAML document under `--header-preprocess=false`) rides on the key node when `to_entries` reuses
//! it as each entry's `key` value, so `-o=props` prints it first (above `0.key`) even when
//! `0.value` is a mapping, and `-o=kyaml` prints it above `key:` rather than `value:`. Repeated
//! keys built by `with_entries` or kept across writes also keep each shadow entry's comments in
//! `-o=kyaml`, `-o=xml`, `-o=lua`, `-o=toml` and `-o=props`.
//! Every expected output was captured from yq v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin;

const XML_SCALAR: &str = "<!-- h -->\n<a>1</a>\n";
const XML_MAP: &str = "<!-- h --><a><b>2</b></a>";
const XML_DECL: &str = "<?xml version=\"1.0\"?>\n<!-- h -->\n<a>1</a>\n";
const XML_DOCTYPE: &str = "<!DOCTYPE a>\n<!-- h -->\n<a>1</a>\n";
const XML_C: &str = "<?xml version=\"1.0\"?>\n<!-- h -->\n<a><b>2</b><c>3</c></a>\n<!-- f -->\n";

const YAML_SCALAR: &str = "# h\na: 1\n";
const YAML_MAP: &str = "# h\na:\n  b: 2\n";
const YAML_TWO: &str = "# h1\na: 1\n# h2\nb: 2\n";
const YAML_TWO_MAPS: &str = "# h1\na:\n  x: 1\n# h2\nb:\n  y: 2\n";
const YAML_KEY_VAL_HEAD: &str = "# hk\na:\n  # hv\n  1\n# hk2\nb: 2\n";
const YAML_KEY_LINE: &str = "a: # lk\n  1 # lv\nb: # lk2\n  x: 2\n";
const YAML_HEAD_FOOT: &str = "# h1\na: 1 # l1\n# f1\n\n# h2\nb: 2\n# f2\n";
const YAML_SEQ: &str = "# h1\n- 1 # l1\n# h2\n- 2 # l2\n";
const YAML_REPEATED: &str = "# h1\na: 1 # x\n# h2\na: 2 # y\nb: 3 # z\n";

/// `(document, flags, filter, what yq v4.53.3 prints)`.
#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    // XML root comment through to_entries: props, kyaml and yaml
    (XML_SCALAR, &["-p=xml", "-o=props"], "to_entries", "# h\n0.key = a\n0.value = 1\n"),
    (XML_SCALAR, &["-p=xml", "-o=kyaml"], "to_entries", "[\n  {\n    # h\n    key: \"a\",\n    value: \"1\",\n  },\n]\n"),
    (XML_SCALAR, &["-p=xml"], "to_entries", "- key: a\n  # h\n  value: \"1\"\n"),
    (XML_MAP, &["-p=xml", "-o=props"], "to_entries", "# h\n0.key = a\n0.value.b = 2\n"),
    (XML_MAP, &["-p=xml", "-o=kyaml"], "to_entries", "[\n  {\n    # h\n    key: \"a\",\n    value: {\n      b: \"2\",\n    },\n  },\n]\n"),
    (XML_MAP, &["-p=xml"], "to_entries", "- key: a\n  # h\n  value:\n    b: \"2\"\n"),
    // YAML with --header-preprocess=false through to_entries
    (YAML_SCALAR, &["--header-preprocess=false", "-o=props"], "to_entries", "# h\n0.key = a\n0.value = 1\n"),
    (YAML_SCALAR, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    # h\n    key: \"a\",\n    value: 1,\n  },\n]\n"),
    (YAML_SCALAR, &["--header-preprocess=false"], "to_entries", "- key: a\n  # h\n  value: 1\n"),
    (YAML_MAP, &["--header-preprocess=false", "-o=props"], "to_entries", "# h\n0.key = a\n0.value.b = 2\n"),
    (YAML_MAP, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    # h\n    key: \"a\",\n    value: {\n      b: 2,\n    },\n  },\n]\n"),
    (YAML_MAP, &["--header-preprocess=false"], "to_entries", "- key: a\n  # h\n  value:\n    b: 2\n"),
    // Control: default header-preprocess keeps the leading comment on the document root
    (YAML_SCALAR, &["-o=props"], "to_entries", "# h\n0.key = a\n0.value = 1\n"),
    (YAML_SCALAR, &["-o=kyaml"], "to_entries", "# h\n[\n  {\n    key: \"a\",\n    value: 1,\n  },\n]\n"),
    (YAML_SCALAR, &[], "to_entries", "# h\n- key: a\n  value: 1\n"),
    (YAML_MAP, &["-o=props"], "to_entries", "# h\n0.key = a\n0.value.b = 2\n"),
    (YAML_MAP, &["-o=kyaml"], "to_entries", "# h\n[\n  {\n    key: \"a\",\n    value: {\n      b: 2,\n    },\n  },\n]\n"),
    (YAML_MAP, &[], "to_entries", "# h\n- key: a\n  value:\n    b: 2\n"),
    // XML declaration / DOCTYPE before comment with with_entries(.key |= "x") (shadow entry)
    (XML_DECL, &["-p=xml", "-o=kyaml"], "with_entries(.key |= \"x\")", "{\n  # h\n  x: \"version=\\\"1.0\\\"\",\n  x: \"1\",\n}\n"),
    (XML_DECL, &["-p=xml", "-o=props"], "with_entries(.key |= \"x\")", "x = 1\n"),
    (XML_DECL, &["-p=xml"], "with_entries(.key |= \"x\")", "# h\nx: version=\"1.0\"\nx: \"1\"\n"),
    (XML_DECL, &["-p=xml", "-o=xml"], "with_entries(.key |= \"x\")", "<!-- h -->\n<x>version=&#34;1.0&#34;</x>\n<x>1</x>\n"),
    (XML_DOCTYPE, &["-p=xml", "-o=kyaml"], "with_entries(.key |= \"x\")", "{\n  # h\n  x: \"DOCTYPE a\",\n  x: \"1\",\n}\n"),
    (XML_DOCTYPE, &["-p=xml", "-o=props"], "with_entries(.key |= \"x\")", "x = 1\n"),
    (XML_DOCTYPE, &["-p=xml"], "with_entries(.key |= \"x\")", "# h\nx: DOCTYPE a\nx: \"1\"\n"),
    (XML_C, &["-p=xml", "-o=props"], "to_entries", "# h\n0.key = +p_xml\n0.value = version=\"1.0\"\n1.key = a\n1.value.b = 2\n1.value.c = 3\n"),
    (XML_C, &["-p=xml", "-o=kyaml"], "to_entries", "[\n  {\n    # h\n    key: \"+p_xml\",\n    value: \"version=\\\"1.0\\\"\",\n  },\n  {\n    key: \"a\",\n    # f\n    value: {\n      b: \"2\",\n      c: \"3\",\n    },\n  },\n]\n"),
    (XML_C, &["-p=xml"], "to_entries", "- key: +p_xml\n  # h\n  value: version=\"1.0\"\n- key: a\n  # f\n\n  value:\n    b: \"2\"\n    c: \"3\"\n"),
    (XML_C, &["-p=xml", "-o=kyaml"], "with_entries(.key |= \"x_\" + .)", "{\n  # h\n  \"x_+p_xml\": \"version=\\\"1.0\\\"\",\n  x_a: {\n    b: \"2\",\n    c: \"3\",\n  },\n  # f\n}\n"),
    (XML_C, &["-p=xml", "-o=props"], "with_entries(.key |= \"x_\" + .)", "# h\nx_+p_xml = version=\"1.0\"\nx_a.b = 2\nx_a.c = 3\n"),
    (XML_C, &["-p=xml"], "with_entries(.key |= \"x_\" + .)", "# h\nx_+p_xml: version=\"1.0\"\nx_a:\n  b: \"2\"\n  c: \"3\"\n# f\n"),
    // Multi-key mappings: to_entries, reverse, roundtrip, with_entries
    (YAML_TWO, &["--header-preprocess=false", "-o=props"], "to_entries", "# h1\n0.key = a\n0.value = 1\n\n# h2\n1.key = b\n1.value = 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    # h1\n    key: \"a\",\n    value: 1,\n  },\n  {\n    # h2\n    key: \"b\",\n    value: 2,\n  },\n]\n"),
    (YAML_TWO, &["--header-preprocess=false"], "to_entries", "- key: a\n  # h1\n  value: 1\n- key: b\n  # h2\n  value: 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=props"], "to_entries | reverse", "# h2\n0.key = b\n0.value = 2\n\n# h1\n1.key = a\n1.value = 1\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=kyaml"], "to_entries | reverse", "[\n  {\n    # h2\n    key: \"b\",\n    value: 2,\n  },\n  {\n    # h1\n    key: \"a\",\n    value: 1,\n  },\n]\n"),
    (YAML_TWO, &["--header-preprocess=false"], "to_entries | reverse", "- key: b\n  # h2\n  value: 2\n- key: a\n  # h1\n  value: 1\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=props"], "to_entries | from_entries", "# h1\na = 1\n\n# h2\nb = 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=kyaml"], "to_entries | from_entries", "{\n  # h1\n  a: 1,\n  # h2\n  b: 2,\n}\n"),
    (YAML_TWO, &["--header-preprocess=false"], "to_entries | from_entries", "# h1\na: 1\n# h2\nb: 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=props"], "with_entries(.key |= \"x_\" + .)", "# h1\nx_a = 1\n\n# h2\nx_b = 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=kyaml"], "with_entries(.key |= \"x_\" + .)", "{\n  # h1\n  x_a: 1,\n  # h2\n  x_b: 2,\n}\n"),
    (YAML_TWO, &["--header-preprocess=false"], "with_entries(.key |= \"x_\" + .)", "# h1\nx_a: 1\n# h2\nx_b: 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=props"], "with_entries(.key |= \"x\")", "# h2\nx = 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=kyaml"], "with_entries(.key |= \"x\")", "{\n  # h1\n  x: 1,\n  # h2\n  x: 2,\n}\n"),
    (YAML_TWO, &["--header-preprocess=false"], "with_entries(.key |= \"x\")", "# h1\nx: 1\n# h2\nx: 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=props"], "with_entries(.value = 9)", "# h1\na = 9\n\n# h2\nb = 9\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=kyaml"], "with_entries(.value = 9)", "{\n  # h1\n  a: 9,\n  # h2\n  b: 9,\n}\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=props"], "with_entries(select(.key != \"a\"))", "# h2\nb = 2\n"),
    (YAML_TWO, &["--header-preprocess=false", "-o=kyaml"], "with_entries(select(.key != \"a\"))", "{\n  # h2\n  b: 2,\n}\n"),
    // Nested mappings, value head comments, key line comments, foot comments
    (YAML_TWO_MAPS, &["--header-preprocess=false", "-o=props"], "to_entries", "# h1\n0.key = a\n0.value.x = 1\n\n# h2\n1.key = b\n1.value.y = 2\n"),
    (YAML_TWO_MAPS, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    # h1\n    key: \"a\",\n    value: {\n      x: 1,\n    },\n  },\n  {\n    # h2\n    key: \"b\",\n    value: {\n      y: 2,\n    },\n  },\n]\n"),
    (YAML_TWO_MAPS, &["--header-preprocess=false"], "to_entries", "- key: a\n  # h1\n  value:\n    x: 1\n- key: b\n  # h2\n  value:\n    y: 2\n"),
    (YAML_KEY_VAL_HEAD, &["--header-preprocess=false", "-o=props"], "to_entries", "# hk\n0.key = a\n\n# hv\n0.value = 1\n\n# hk2\n1.key = b\n1.value = 2\n"),
    (YAML_KEY_VAL_HEAD, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    # hk\n    key: \"a\",\n    # hv\n    value: 1,\n  },\n  {\n    # hk2\n    key: \"b\",\n    value: 2,\n  },\n]\n"),
    (YAML_KEY_VAL_HEAD, &["--header-preprocess=false"], "to_entries", "- key: a\n  # hk\n  value: 1\n  # hv\n- key: b\n  # hk2\n  value: 2\n"),
    (YAML_KEY_LINE, &["--header-preprocess=false", "-o=props"], "to_entries", "# lk\n0.key = a\n\n# lv\n0.value = 1\n\n# lk2\n1.key = b\n1.value.x = 2\n"),
    (YAML_KEY_LINE, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    key: \"a\", # lk\n    value: 1, # lv\n  },\n  {\n    key: \"b\", # lk2\n    value: {\n      x: 2,\n    },\n  },\n]\n"),
    (YAML_KEY_LINE, &["--header-preprocess=false"], "to_entries", "- key: a # lk\n  value: 1 # lv\n- key: b # lk2\n  value:\n    x: 2\n"),
    (YAML_HEAD_FOOT, &["--header-preprocess=false", "-o=props"], "to_entries", "# h1\n0.key = a\n\n# l1\n0.value = 1\n\n# h2\n1.key = b\n1.value = 2\n"),
    (YAML_HEAD_FOOT, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    # h1\n    key: \"a\",\n    # f1\n    value: 1, # l1\n  },\n  {\n    # h2\n    key: \"b\",\n    # f2\n    value: 2,\n  },\n]\n"),
    (YAML_HEAD_FOOT, &["--header-preprocess=false"], "to_entries", "- key: a\n  # f1\n\n  # h1\n  value: 1 # l1\n- key: b\n  # f2\n\n  # h2\n  value: 2\n"),
    // Sequence to_entries and roundtrip
    (YAML_SEQ, &["--header-preprocess=false", "-o=props"], "to_entries", "0.key = 0\n\n# h1 l1\n0.value = 1\n1.key = 1\n\n# h2 l2\n1.value = 2\n"),
    (YAML_SEQ, &["--header-preprocess=false", "-o=kyaml"], "to_entries", "[\n  {\n    key: 0,\n    # h1\n    value: 1, # l1\n  },\n  {\n    key: 1,\n    # h2\n    value: 2, # l2\n  },\n]\n"),
    (YAML_SEQ, &["--header-preprocess=false"], "to_entries", "- key: 0\n  value: 1 # l1\n  # h1\n- key: 1\n  value: 2 # l2\n  # h2\n"),
    (YAML_SEQ, &["--header-preprocess=false", "-o=props"], "to_entries | from_entries", "# h1 l1\n0 = 1\n\n# h2 l2\n1 = 2\n"),
    (YAML_SEQ, &["--header-preprocess=false", "-o=kyaml"], "to_entries | from_entries", "{\n  # h1\n  \"0\": 1, # l1\n  # h2\n  \"1\": 2, # l2\n}\n"),
    (YAML_SEQ, &["--header-preprocess=false"], "to_entries | from_entries", "0: 1 # l1\n# h1\n1: 2 # l2\n# h2\n"),
    // Indexed, wrapped and props-option forms
    (XML_MAP, &["-p=xml", "-o=props"], "to_entries | .[0]", "# h\nkey = a\nvalue.b = 2\n"),
    (XML_MAP, &["-p=xml", "-o=kyaml"], "to_entries | .[0]", "{\n  # h\n  key: \"a\",\n  value: {\n    b: \"2\",\n  },\n}\n"),
    (XML_MAP, &["-p=xml"], "to_entries | .[0]", "key: a\n# h\nvalue:\n  b: \"2\"\n"),
    (XML_SCALAR, &["-p=xml", "-o=kyaml"], "to_entries | .[0].key", "# h\n\"a\"\n"),
    (XML_SCALAR, &["-p=xml"], "to_entries | .[0].key", "a\n"),
    (XML_SCALAR, &["-p=xml", "-o=props"], "[to_entries]", "# h\n0.0.key = a\n0.0.value = 1\n"),
    (XML_SCALAR, &["-p=xml", "-o=props"], "{\"x\": to_entries}", "# h\nx.0.key = a\nx.0.value = 1\n"),
    (XML_MAP, &["-p=xml", "-o=props"], "{\"x\": to_entries}", "# h\nx.0.key = a\nx.0.value.b = 2\n"),
    (XML_SCALAR, &["-p=xml", "-o=props", "--properties-array-brackets"], "to_entries", "# h\n0.key = a\n0.value = 1\n"),
    (XML_SCALAR, &["-p=xml", "-o=props", "--properties-separator", ": "], "to_entries", "# h\n0.key: a\n0.value: 1\n"),
    // Shadow comments on a repeated key across encoders after a write
    (YAML_REPEATED, &["--header-preprocess=false", "-o=kyaml"], ".q = 1", "{\n  # h1\n  a: 1, # x\n  # h2\n  a: 2, # y\n  b: 3, # z\n  q: 1,\n}\n"),
    (YAML_REPEATED, &["--header-preprocess=false", "-o=lua"], ".q = 1", "return {\n\t[\"a\"] = 1; -- x\n\t[\"a\"] = 2; -- y\n\t[\"b\"] = 3; -- z\n\t[\"q\"] = 1;\n};\n"),
    (YAML_REPEATED, &["--header-preprocess=false", "-o=toml"], ".q = 1", "a = 1  # x\na = 2  # y\nb = 3  # z\nq = 1\n"),
    (YAML_REPEATED, &["--header-preprocess=false", "-o=xml"], ".q = 1", "<!-- h1 -->\n<a>1<!-- x --></a><!-- h2 -->\n\n<a>2<!-- y --></a>\n<b>3<!-- z --></b>\n<q>1</q>\n"),
    (YAML_REPEATED, &["--header-preprocess=false", "-o=props"], ".q = 1", "# h2 y\na = 2\n\n# z\nb = 3\nq = 1\n"),
];

#[test]
fn to_entries_keeps_key_comments_on_key_node_9489() -> Result<()> {
    let mut wrong = Vec::new();
    for (document, flags, filter, expected) in ROWS {
        let (stdout, code) = run_yq_stdin(filter, document, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter} over {document:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code})"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
