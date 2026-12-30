//! #9171: the nodes a stage appends to a sequence keep their quoting, comments and flow style beside
//! a stage that writes elsewhere (`.a += .c | .x = 1`), as yq appends a clone of each. Every output
//! was captured from yq v4.53.3.

use crate::run_yq_stdin;
use anyhow::Result;

const DOC: &str = r#"# head
name: 'app' # nm
x: 1 # xc
tags: # tg
  - "p" # one
  - q
more:
  - 'm1' # mc
  # above
  - m2

  # foot
users:
  - name: "ann" # n1
    age: 1
  - name: 'bob'
    age: 2 # a2
cfg:
  port: 80 # http
  opts: [1, "b"]
# eof
"#;

/// Items at the indent of their key, with comments before a blank line and at the end of the file.
const TIGHT: &str = r#"more:
- 0x1F # hx
- ~
- k: "v" # kc
  # below

# mid
tags:
- 'p'

# end
"#;

const BESIDE: &[(&str, &str)] = &[
    (".tags += .more | .x = 2", "# head\nname: 'app' # nm\nx: 2 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".x = 2 | .tags += .more", "# head\nname: 'app' # nm\nx: 2 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags = .tags + .more | .new = \"n\"", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n\nnew: n\n"),
    (".tags += .more | .cfg.port += 1", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 81 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .users[0].name | .name = \"z\"", "# head\nname: 'z' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - \"ann\" # n1\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".x = 2 | .tags = .tags + .users[1].name", "# head\nname: 'app' # nm\nx: 2 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - \"bob\"\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .cfg | .x |= . + 1", "# head\nname: 'app' # nm\nx: 2 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - port: 80 # http\n    opts: [1, \"b\"]\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".users += .cfg | .x = 3", "# head\nname: 'app' # nm\nx: 3 # xc\ntags: # tg\n  - \"p\" # one\n  - q\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\n  - port: 80 # http\n    opts: [1, \"b\"]\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .more | .users += .cfg | .x = 3", "# head\nname: 'app' # nm\nx: 3 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\n  - port: 80 # http\n    opts: [1, \"b\"]\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .more | .users[0].name += \"z\"", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"annz\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".users[].age += 1 | .tags += .more", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 2\n  - name: 'bob'\n    age: 3 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    ("del(.users[0]) | .tags += .more", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .more | (.x, .y) = 3", "# head\nname: 'app' # nm\nx: 3 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n\ny: 3\n"),
    (".tags += .more | .cfg *= {\"z\": 1}", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n  z: 1\n# eof\n"),
    (".tags += .more | .new = .cfg", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n\nnew:\n  port: 80 # http\n  opts: [1, \"b\"]\n"),
    (".tags += .more | del(.cfg, .x)", "# head\nname: 'app' # nm\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\n"),
    (".tags += .more | with(.cfg; .port = 1)", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 1 # http\n  opts: [1, \"b\"]\n# eof\n"),
];

/// A write after the append leaves the clones as they were.
const WRITTEN_LATER: &[(&str, &str)] = &[
    (".tags += .more | .more = [] | .x = 1", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore: []\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .more | .more[0] = \"k\"", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nmore:\n  - 'k' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .users[0].name | .users[0].name = \"k\"", "# head\nname: 'app' # nm\nx: 1 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - \"ann\" # n1\nmore:\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"k\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
    (".tags += .more | .x = 2 | del(.more)", "# head\nname: 'app' # nm\nx: 2 # xc\ntags: # tg\n  - \"p\" # one\n  - q\n  - 'm1' # mc\n  # above\n  - m2\n  # foot\nusers:\n  - name: \"ann\" # n1\n    age: 1\n  - name: 'bob'\n    age: 2 # a2\ncfg:\n  port: 80 # http\n  opts: [1, \"b\"]\n# eof\n"),
];

const TIGHT_ROWS: &[(&str, &str)] = &[
    (".tags += .more | .more[0] = 1", "more:\n  - 1 # hx\n  - ~\n  - k: \"v\" # kc\n    # below\n# mid\ntags:\n  - 'p'\n  - 0x1F # hx\n  - ~\n  - k: \"v\" # kc\n    # below\n# end\n"),
    (".new = 1 | .tags += .more", "more:\n  - 0x1F # hx\n  - ~\n  - k: \"v\" # kc\n    # below\n# mid\ntags:\n  - 'p'\n  - 0x1F # hx\n  - ~\n  - k: \"v\" # kc\n    # below\nnew: 1\n# end\n"),
    (".tags += .more[2] | .more[1] = 5", "more:\n  - 0x1F # hx\n  - 5\n  - k: \"v\" # kc\n    # below\n# mid\ntags:\n  - 'p'\n  - k: \"v\" # kc\n    # below\n# end\n"),
];

fn check(doc: &str, rows: &[(&str, &str)]) -> Result<()> {
    for &(filter, want) in rows {
        let (out, code) = run_yq_stdin(filter, doc, &[])?;
        assert_eq!(code, 0, "{filter}");
        assert_eq!(out, want, "{filter}");
    }
    Ok(())
}

#[test]
fn test_9171_append_beside_another_write_clones_its_nodes() -> Result<()> {
    check(DOC, BESIDE)?;
    check(DOC, WRITTEN_LATER)
}

#[test]
fn test_9171_append_beside_another_write_keeps_comments_at_a_blank_and_the_end() -> Result<()> {
    check(TIGHT, TIGHT_ROWS)
}
