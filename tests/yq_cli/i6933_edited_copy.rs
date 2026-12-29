//! #6933: a mapping or sequence read from one node, given scalar writes or a `+` or `*`, and written to
//! another node keeps the presentation yq's copy of the node brings: flow style, comments, tags and
//! the quoting of every scalar that was not written.
//!
//! Every expected output in `ROWS` was captured live from pinned yq v4.53.3. `DIFFERS` pins the
//! recorded differences (docs/compliance/yq/limitations.md).

use anyhow::Result;

use crate::run_yq_stdin_with_stderr;

const SVC: &str = "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk: old # kc\n";
const FLOW: &str =
    "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\n";
const TAG: &str = "m: !foo {x: 0x10, y: !!str 2, w: ~, v: \"q\"} # mc\nk: {old: 1} # kc\n";
const NEST: &str = "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\n";
const SHARED: &str = "m: {x: \"u\", y: 2} # mc\nn: {x: &q 1, y: \"2\"} # nc\nr: *q\n";

/// Document, filter and whole output.
type Row = (&'static str, &'static str, &'static str);

#[rustfmt::skip]
const ROWS: &[Row] = &[
    (SVC, ".svc.c = (.svc.a | .port = 8080)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 8080 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\n  c:\n    image: \"nginx\" # img\n    port: 8080 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\nk: old # kc\n"),
    (SVC, ".svc.c = (.svc.a | .image = \"httpd\")", "svc:\n  # ha\n  a: # ac\n    image: \"httpd\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\n  c:\n    image: \"httpd\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\nk: old # kc\n"),
    (SVC, ".k = (.svc.a | .port |= . + 1)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 81 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 81 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .port += 1)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 81 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 81 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .port = 1 | .image = \"x\")", "svc:\n  # ha\n  a: # ac\n    image: \"x\" # img\n    port: 1 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"x\" # img\n  port: 1 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .port = 1 | del(.env))", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 1 # p\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 1 # p\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | del(.env) | .port = 1)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 1 # p\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 1 # p\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | omit([\"env\"]) | .port = 1)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 1 # p\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .opts.q = \"7\")", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '7', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 80 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '7', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .env[0] = \"W\")", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['W', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 80 # p\n  # he\n  env: ['W', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .env = 5)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: 5 # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 80 # p\n  # he\n  env: 5 # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | . * {\"port\": 9})", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | . + {\"port\": 9})", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | . * {\"port\": 9, \"new\": \"v\"})", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n  new: v\n"),
    (SVC, ".k = (.svc.a | . * {\"opts\": {\"q\": \"8\"}})", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 80 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '8', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | . * {\"env\": [\"only\"]})", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 80 # p\n  # he\n  env: [only] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | . + {\"new\": \"v\"} | del(.port))", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n  new: v\n"),
    (SVC, ".k = (.svc.a | del(.port) | . * {\"new\": \"v\"})", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n  new: v\n"),
    (SVC, ".k = (.svc.a | . * {\"new\": .image})", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 80 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n  new: \"nginx\" # img\n"),
    (SVC, ".k = (.svc.a | .port = 9) | .q = 1", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 9 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\nq: 1 # kc\n"),
    (SVC, ".q = 1 | .k = (.svc.a | .port = 9)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 9 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\nq: 1 # kc\n"),
    (SVC, ".k = (.svc.a | . * {\"port\": 9}) | .n = .k", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\nn: # kc\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .port = 9) | .n = .k", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 9 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\nn: # kc\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .port = 9) | del(.svc.a)", "svc:\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | . * {\"port\": 9}) | del(.svc)", "k:\n  image: \"nginx\" # img\n  port: 9 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .port = 9 | .port += 1)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 10 # p\n    # he\n    env: ['X', \"Y\"] # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 10 # p\n  # he\n  env: ['X', \"Y\"] # e\n  opts: {q: '1', r: 2} # o\n"),
    (SVC, ".k = (.svc.a | .env = null)", "svc:\n  # ha\n  a: # ac\n    image: \"nginx\" # img\n    port: 80 # p\n    # he\n    env: null # e\n    opts: {q: '1', r: 2} # o\n  b: {image: \"z\", port: 1} # bc\nk:\n  image: \"nginx\" # img\n  port: 80 # p\n  # he\n  env: null # e\n  opts: {q: '1', r: 2} # o\n"),
    (FLOW, ".k = (.m | .x = 9)", "m: {x: 9, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: {x: 9, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | .x = 9)", "m: {x: 9, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {x: 9, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | .x |= 9)", "m: {x: 9, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {x: 9, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | .y = \"n\")", "m: {x: 1, y: \"n\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {x: 1, y: \"n\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | .z += \"0\")", "m: {x: 1, y: \"two\", z: '30'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {x: 1, y: \"two\", z: '30'} # mc\n"),
    (FLOW, ".n = (.m | . * {\"x\": 9})", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {x: 9, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.m | . + {\"w\": 9})", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {x: 1, y: \"two\", z: '3', w: 9} # mc\n"),
    (FLOW, ".n = (.m | . + {})", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {x: 1, y: \"two\", z: '3'} # mc\n"),
    (FLOW, ".n = (.e | . + {\"w\": 9})", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn:\n  w: 9\n"),
    (FLOW, ".n = (.s | .[0] = \"q\")", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"q\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: [\"q\", 'a', x] # sc\n"),
    (FLOW, ".n = (.s | .[1] += \"q\")", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'aq', x] # sc\ne: {} # ec\nk: old # kc\nn: [\"b\", 'aq', x] # sc\n"),
    (FLOW, ".n = (.s | . + [\"n\"])", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: [\"b\", 'a', x, n] # sc\n"),
    (FLOW, ".n = (.s | . + \"n\")", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: [\"b\", 'a', x, \"n\"] # sc\n"),
    (FLOW, ".n = (.m | . + {\"w\": 9} | omit([\"x\"]))", "m: {x: 1, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\nn: {y: \"two\", z: '3', w: 9} # mc\n"),
    (FLOW, ".m = (.m | .x = 9)", "m: {x: 9, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\n"),
    (FLOW, ".m = (.m | . * {\"x\": 9})", "m: {x: 9, y: \"two\", z: '3'} # mc\ns: [\"b\", 'a', x] # sc\ne: {} # ec\nk: old # kc\n"),
    (TAG, ".k = (.m | .x = 9)", "m: !foo {x: 9, y: !!str 2, w: ~, v: \"q\"} # mc\nk: !foo {x: 9, y: !!str 2, w: ~, v: \"q\"} # mc\n"),
    (TAG, ".k = (.m | .y = 9)", "m: !foo {x: 0x10, y: 9, w: ~, v: \"q\"} # mc\nk: !foo {x: 0x10, y: 9, w: ~, v: \"q\"} # mc\n"),
    (TAG, ".k = (.m | .y = \"n\")", "m: !foo {x: 0x10, y: !!str n, w: ~, v: \"q\"} # mc\nk: !foo {x: 0x10, y: !!str n, w: ~, v: \"q\"} # mc\n"),
    (TAG, ".k = (.m | .w = 9)", "m: !foo {x: 0x10, y: !!str 2, w: 9, v: \"q\"} # mc\nk: !foo {x: 0x10, y: !!str 2, w: 9, v: \"q\"} # mc\n"),
    (TAG, ".k = (.m | .v = null)", "m: !foo {x: 0x10, y: !!str 2, w: ~, v: null} # mc\nk: !foo {x: 0x10, y: !!str 2, w: ~, v: null} # mc\n"),
    (TAG, ".k = (.m | . * {\"x\": 9})", "m: !foo {x: 0x10, y: !!str 2, w: ~, v: \"q\"} # mc\nk: !foo {x: 9, y: !!str 2, w: ~, v: \"q\"} # mc\n"),
    (TAG, ".k = (.m | . + {\"y\": 9})", "m: !foo {x: 0x10, y: !!str 2, w: ~, v: \"q\"} # mc\nk: !foo {x: 0x10, y: 9, w: ~, v: \"q\"} # mc\n"),
    (NEST, ".n = (.o | .x = 9)", "o:\n  x: 9 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  x: 9 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o | .w.p = \"2\")", "o:\n  x: 1 # xc\n  w: {p: \"2\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  x: 1 # xc\n  w: {p: \"2\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o | .v[1].k = \"2\")", "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"2\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"2\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o | .v = 1)", "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v: 1\n  t: |\n    text\n  e:\nz: 1\nn:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v: 1\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o | .t = \"u\")", "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |-\n    u\n  e:\nz: 1\nn:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |-\n    u\n  e:\n"),
    (NEST, ".n = (.o | .e = 1)", "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e: 1\nz: 1\nn:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e: 1\n"),
    (NEST, ".n = (.o | . * {\"w\": {\"p\": 2}})", "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  x: 1 # xc\n  w: {p: 2, q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o | . + {\"w\": 1})", "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn:\n  x: 1 # xc\n  w: 1\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n"),
    (NEST, ".n = (.o.w | .p = \"2\")", "o:\n  x: 1 # xc\n  w: {p: \"2\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\nz: 1\nn: {p: \"2\", q: 'z'} # wc\n"),
    (NEST, ".o.n = (.o.w | .p = \"2\")", "o:\n  x: 1 # xc\n  w: {p: \"2\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n  n: {p: \"2\", q: 'z'} # wc\nz: 1\n"),
    (NEST, ".o.n = (.o.w | . * {\"r\": 1})", "o:\n  x: 1 # xc\n  w: {p: \"1\", q: 'z'} # wc\n  v:\n    - 'a' # ac\n    # hb\n    - {k: \"v\"}\n  t: |\n    text\n  e:\n  n: {p: \"1\", q: 'z', r: 1} # wc\nz: 1\n"),
    (SHARED, ".k = (.m | .x = 9)", "m: {x: 9, y: 2} # mc\nn: {x: &q 1, y: \"2\"} # nc\nr: *q\nk: {x: 9, y: 2} # mc\n"),
    (SHARED, ".k = (.m | . * {\"y\": 3})", "m: {x: \"u\", y: 2} # mc\nn: {x: &q 1, y: \"2\"} # nc\nr: *q\nk: {x: \"u\", y: 3} # mc\n"),
];

/// A source that holds an anchor, and writes of something other than a scalar literal or `. OP literal`.
#[rustfmt::skip]
const DIFFERS: &[Row] = &[
    (SHARED, ".k = (.n | .x = 9)", "m: {x: \"u\", y: 2} # mc\nn: {x: &q 9, y: \"2\"} # nc\nr: *q\nk:\n  x: 9\n  y: \"2\"\n"),
    (SHARED, ".k = (.n | . * {\"x\": 9})", "m: {x: \"u\", y: 2} # mc\nn: {x: &q 1, y: \"2\"} # nc\nr: *q\nk:\n  x: 9\n  y: \"2\"\n"),
    (SHARED, ".k = (.m | .x |= upcase)", "m: {x: \"U\", y: 2} # mc\nn: {x: &q 1, y: \"2\"} # nc\nr: *q\nk:\n  x: U\n  y: 2\n"),
    (SHARED, ".k = (.m | .x = [\"a\"])", "m: {x: [a], y: 2} # mc\nn: {x: &q 1, y: \"2\"} # nc\nr: *q\nk:\n  x:\n    - a\n  y: 2\n"),
    (SHARED, ".k = (.m | .y = .x)", "m: {x: \"u\", y: u} # mc\nn: {x: &q 1, y: \"2\"} # nc\nr: *q\nk:\n  x: u\n  y: u\n"),
];

#[test]
fn an_edited_copy_keeps_presentation_when_written_elsewhere_6933() -> Result<()> {
    check(ROWS)
}

#[test]
fn what_the_edited_copy_does_not_follow_6933() -> Result<()> {
    check(DIFFERS)
}

fn check(rows: &[Row]) -> Result<()> {
    let mut wrong = Vec::new();
    for (doc, filter, expected) in rows {
        let (stdout, stderr, code) = run_yq_stdin_with_stderr(filter, doc, &[])?;
        if (stdout.as_str(), code) != (*expected, 0) {
            wrong.push(format!(
                "{filter} over {doc:?}\n  expected: {expected:?}\n  ours:     {stdout:?} ({code}) {stderr}"
            ));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
    Ok(())
}
