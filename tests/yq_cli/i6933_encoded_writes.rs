//! #6933: the text a write stores of a value it built, reshaped or edited, or encodes behind another
//! write, keeps the presentation of that value's nodes. Every expected output is captured from yq
//! v4.53.3.

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const PLAIN: &str = "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: OLD\nz: 'q' # zc\n";
const CONFIG: &str = "apiVersion: v1\nkind: ConfigMap\ndata: {}\ncfg:\n  # where\n  host: \"h\" # hh\n  port: 80\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n";
const DOCS: &str = "c: {a: \"1\", b: 2} # c1\n---\nc: {a: \"3\"}\n";

#[rustfmt::skip]
const ROWS: &[(&str, &[&str], &str, &str)] = &[
    (PLAIN, &[], ".k = (.m|del(.app) | to_yaml)", "m: {tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  {tier: 'front'} # c\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = (.b|.x = \"7\" | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"7\" # l\n  y: [1, 2]\nk: |\n  # hd\n  x: \"7\" # l\n  y: [1, 2]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = (.m|pick([\"app\"]) | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  {app: web} # c\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = (.b|omit([\"x\"]) | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  y: [1, 2]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = (.b * {\"x\": \"3\"} | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  # hd\n  x: \"3\" # l\n  y: [1, 2]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = ([.m] | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  - {app: web, tier: 'front'} # c\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = ({\"w\": .b} | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  w:\n    # hd\n    x: \"1\" # l\n    y: [1, 2]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = (.s|reverse | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  [b, \"a\"]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = (.s|map(.) | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  [\"a\", b]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".new = (.b|to_entries | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: OLD\nz: 'q' # zc\nnew: |\n  - key: x\n    # hd\n    value: \"1\" # l\n  - key: y\n    value: [1, 2]\n"),
    (PLAIN, &[], ".new = (.b|with_entries(.) | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: OLD\nz: 'q' # zc\nnew: |\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\n"),
    (PLAIN, &[], ".new = (.s|sort | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: OLD\nz: 'q' # zc\nnew: |\n  [\"a\", b]\n"),
    (PLAIN, &[], ".new = (.s + [\"n\"] | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: OLD\nz: 'q' # zc\nnew: |\n  [\"a\", b, n]\n"),
    (PLAIN, &[], ".z = (.b.y|.[0:1] | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: OLD\nz: '- 1\n\n' # zc\n"),
    (PLAIN, &[], ".m.app = \"q\" | .k = (.m | to_yaml)", "m: {app: q, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  {app: q, tier: 'front'} # c\nz: 'q' # zc\n"),
    (PLAIN, &[], "del(.b.x) | .k = (.b | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  y: [1, 2]\nk: |\n  y: [1, 2]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".b.x = \"2\" | .new = (.b | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"2\" # l\n  y: [1, 2]\nk: OLD\nz: 'q' # zc\nnew: |\n  # hd\n  x: \"2\" # l\n  y: [1, 2]\n"),
    (PLAIN, &[], ".s += [\"z\"] | .k = (.s|reverse | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b, z]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  [z, b, \"a\"]\nz: 'q' # zc\n"),
    (PLAIN, &[], ".b line_comment = \"hey\" | .k = (.m|pick([\"app\"]) | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: | # hey\n  {app: web} # c\nz: 'q' # zc\n"),
    (PLAIN, &[], ".b.x |= . + \"0\" | .m.new = 1 | .k = ({\"b\": .b, \"m\": .m} | to_yaml)", "m: {app: web, tier: 'front', new: 1} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"10\" # l\n  y: [1, 2]\nk: |\n  b:\n    # hd\n    x: \"10\" # l\n    y: [1, 2]\n  m:\n    app: web\n    tier: 'front'\n    new: 1\nz: 'q' # zc\n"),
    (PLAIN, &[], ".k = (.b.x | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"1\" # l\n  y: [1, 2]\nk: |\n  1\nz: 'q' # zc\n"),
    (PLAIN, &[], ".b.x = \"2\" | .k = (.b.x | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"2\" # l\n  y: [1, 2]\nk: |\n  2\nz: 'q' # zc\n"),
    (PLAIN, &[], ".b.x = \"2\" | .k = (.nope | to_yaml)", "m: {app: web, tier: 'front'} # c\ns: [\"a\", b]\nb:\n  # hd\n  x: \"2\" # l\n  y: [1, 2]\nk: OLD\nz: 'q' # zc\n"),
    (CONFIG, &[], ".data[\"c.yaml\"] = (.cfg|del(.port) | to_yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c.yaml: |\n    # where\n    host: \"h\" # hh\n    tls: {cert: 'c', key: \"k\"} # t\n    names: [\"a\", 'b'] # n\ncfg:\n  # where\n  host: \"h\" # hh\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".cfg.port = 81 | .data[\"c.yaml\"] = (.cfg | to_yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c.yaml: |\n    # where\n    host: \"h\" # hh\n    port: 81\n    tls: {cert: 'c', key: \"k\"} # t\n    names: [\"a\", 'b'] # n\ncfg:\n  # where\n  host: \"h\" # hh\n  port: 81\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".cfg.host = \"z\" | .cfg.port += 1 | .data[\"c.yaml\"] = ({\"cfg\": .cfg} | to_yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c.yaml: |\n    cfg:\n      # where\n      host: \"z\" # hh\n      port: 81\n      tls: {cert: 'c', key: \"k\"} # t\n      names: [\"a\", 'b'] # n\ncfg:\n  # where\n  host: \"z\" # hh\n  port: 81\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".data[\"c.yaml\"] = (.cfg|pick([\"host\", \"tls\"]) | to_yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c.yaml: |\n    # where\n    host: \"h\" # hh\n    tls: {cert: 'c', key: \"k\"} # t\ncfg:\n  # where\n  host: \"h\" # hh\n  port: 80\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".x = 1 | .data[\"c.yaml\"] = (.cfg.tls * {\"key\": \"z\"} | to_yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c.yaml: |\n    {cert: 'c', key: \"z\"} # t\ncfg:\n  # where\n  host: \"h\" # hh\n  port: 80\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\nx: 1\n"),
    (CONFIG, &["-P"], ".cfg.port = 81 | .data.c = (.cfg | @yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c: |\n    # where\n    host: \"h\" # hh\n    port: 81\n    tls: {cert: 'c', key: \"k\"} # t\n    names: [\"a\", 'b'] # n\ncfg:\n  # where\n  host: h # hh\n  port: 81\n  tls:\n    cert: c\n    key: k\n  names: # t\n    - a\n    - b\n"),
    (CONFIG, &["-o=json", "-I=0"], ".cfg.port = 81 | .data.c = (.cfg | @yaml)", "{\"apiVersion\":\"v1\",\"kind\":\"ConfigMap\",\"data\":{\"c\":\"# where\\nhost: \\\"h\\\" # hh\\nport: 81\\ntls: {cert: 'c', key: \\\"k\\\"} # t\\nnames: [\\\"a\\\", 'b'] # n\\n\"},\"cfg\":{\"host\":\"h\",\"port\":81,\"tls\":{\"cert\":\"c\",\"key\":\"k\"},\"names\":[\"a\",\"b\"]}}\n"),
    (CONFIG, &["-I=4"], ".cfg.port = 81 | .data.c = (.cfg | @yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n    c: |\n        # where\n        host: \"h\" # hh\n        port: 81\n        tls: {cert: 'c', key: \"k\"} # t\n        names: [\"a\", 'b'] # n\ncfg:\n    # where\n    host: \"h\" # hh\n    port: 81\n    tls: {cert: 'c', key: \"k\"} # t\n    names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".data.c = (.cfg | pick([\"tls\"]) | to_yaml(4))", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c: |\n    tls: {cert: 'c', key: \"k\"} # t\ncfg:\n  # where\n  host: \"h\" # hh\n  port: 80\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".data.a = (.cfg | pick([\"tls\"]) | to_yaml) | .data.b = (.cfg.names | reverse | @yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  a: |\n    tls: {cert: 'c', key: \"k\"} # t\n  b: |\n    ['b', \"a\"] # n\ncfg:\n  # where\n  host: \"h\" # hh\n  port: 80\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".cfg.port = 81 | .data.c = (.cfg | to_yaml) | .data.c", "# where\nhost: \"h\" # hh\nport: 81\ntls: {cert: 'c', key: \"k\"} # t\nnames: [\"a\", 'b'] # n\n\n"),
    (CONFIG, &[], ".cfg.port = 81 | .cfg |= to_yaml", "apiVersion: v1\nkind: ConfigMap\ndata: {}\ncfg: |\n  # where\n  host: \"h\" # hh\n  port: 81\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a\", 'b'] # n\n"),
    (CONFIG, &[], ".cfg |= (pick([\"tls\"]) | to_yaml)", "apiVersion: v1\nkind: ConfigMap\ndata: {}\ncfg: |\n  tls: {cert: 'c', key: \"k\"} # t\n"),
    (CONFIG, &[], ".cfg.names[] |= . + \"!\" | .data.c = (.cfg.names | to_yaml)", "apiVersion: v1\nkind: ConfigMap\ndata:\n  c: |\n    [\"a!\", 'b!'] # n\ncfg:\n  # where\n  host: \"h\" # hh\n  port: 80\n  tls: {cert: 'c', key: \"k\"} # t\n  names: [\"a!\", 'b!'] # n\n"),
    (DOCS, &[], ".c.b = 5 | .t = (.c | to_yaml)", "c: {a: \"1\", b: 5} # c1\nt: |\n  {a: \"1\", b: 5} # c1\n---\nc: {a: \"3\", b: 5}\nt: |\n  {a: \"3\", b: 5}\n"),
];

#[test]
fn an_encoded_value_keeps_presentation_when_a_write_stores_it_6933() -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, flags, filter, expected) in ROWS {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, flags)?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{flags:?} {filter} over {doc:?}\n  yq:   {expected:?}\n  ours: {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
