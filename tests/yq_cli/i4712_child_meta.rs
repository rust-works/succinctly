//! #4712: post-write child & sequence metadata, `map`/`sort_by`/`group_by`/`unique_by`, and `|=`
//! body positions. Every yq expectation below was captured live from pinned yq v4.53.3.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin_with_stderr};

const JSON: &[&str] = &["-o=json", "-I=0"];
const DOC: &str = "x: 1\na:\n  # hb\n  b: &ab 'bee' # lcb\n  c: &ac \"see\" # lcc\n  d: &ad\n    # he\n    'e': &ae 'eee' # lce\n    f: &af [10, 20] # lcf\n  ef: &aef [] # lcef\n  em: &aem {} # lcem\n  al: *ab # lcal\n  n: ~\n  n3:\n  num: &anum 5 # lcn\narr:\n  # h0\n  - &a0 \"zero\" # lc0\n  # h1\n  - &a1 'one' # lc1\n  - &a2 {k: &ak 'val' # lck\n    } # lc2\n";
const MULTI: &str = "x: 1\na: {b: 'one' # c1\n}\n---\nx: 2\na: {b: \"two\" # c2\n}\n";

#[test]
#[rustfmt::skip]
fn post_write_child_metadata_and_update_body_positions_4712() -> Result<()> {
    let check = |doc: &str, flags: &[&str], rows: &[(&str, &str)]| -> Result<()> {
        for &(f, exp) in rows {
            let (out, err, code) = run_yq_stdin_with_stderr(f, doc, flags)?;
            assert_eq!((code, out.as_str()), (0, exp), "`{f}`: {err:?}");
        }
        Ok(())
    };
    check(DOC, JSON, &[
        (".a | del(.b) | .c | [line, column, style, anchor, alias, line_comment]", "[5,6,\"double\",\"ac\",\"see\",\"lcc\"]\n"),
        (".x = 9 | [(.a.d.e | [line, column, style, anchor, alias, line_comment]), (.arr[0] | [line, column, style, anchor, line_comment, head_comment])]", "[[8,10,\"single\",\"ae\",\"eee\",\"lce\"],[18,5,\"double\",\"a0\",\"lc0\",\"h0\"]]\n"),
        ("del(.x) | .a as $v | [($v.d.e | [line, style, anchor, line_comment]), ($v.d.e | select(style == \"single\") | anchor)]", "[[8,\"single\",\"ae\",\"lce\"],\"ae\"]\n"),
        (".a | sort_keys(.) | pick([\"c\"]) | omit([\"b\"]) | .c | [line, style, anchor, line_comment]", "[5,\"double\",\"ac\",\"lcc\"]\n"),
        ("[(.a + {\"z\": 1} | .c | [line, style, anchor]), (.a + {\"c\": \"x\"} | .c | [line, style, anchor])]", "[[5,\"double\",\"ac\"],[0,\"\",\"\"]]\n"),
        ("[(.a * {\"c\": \"x\"} | .c | [line, style, anchor, line_comment]), (.a * {\"c\": 9} | .c | [line, style, anchor, line_comment])]", "[[5,\"double\",\"\",\"lcc\"],[5,\"\",\"\",\"lcc\"]]\n"),
        (".a | del(.b) | .c | . + \"!\" | [line, style, anchor, alias, line_comment]", "[5,\"double\",\"ac\",\"see!\",\"lcc\"]\n"),
        ("del(.arr[0]) | .arr[1].k | [line, style, anchor, line_comment]", "[21,\"single\",\"ak\",\"lck\"]\n"),
        ("del(.arr[0]) | .arr += [\"add\"] | [.arr[] | [line, style, anchor, line_comment, head_comment]]", "[[20,\"single\",\"a1\",\"lc1\",\"h1\"],[21,\"flow\",\"a2\",\"lc2\",\"\"],[0,\"\",\"\",\"\",\"\"]]\n"),
        (".arr[0] = 9 | [.arr[] | [line, style, anchor, line_comment]]", "[[18,\"\",\"a0\",\"lc0\"],[20,\"single\",\"a1\",\"lc1\"],[21,\"flow\",\"a2\",\"lc2\"]]\n"),
        (".arr | del(.[0]) | [map([line, style, anchor, line_comment]), sort_by(style), (group_by(style) | length), (unique_by(style) | length)]", "[[[20,\"single\",\"a1\",\"lc1\"],[21,\"flow\",\"a2\",\"lc2\"]],[{\"k\":\"val\"},\"one\"],2,2]\n"),
        (".a.d | del(.f) | [line, map(style), map(anchor), map(line_comment), map_values(style)]", "[6,[\"single\"],[\"ae\"],[\"lce\"],{\"e\":\"single\"}]\n"),
        (".a.b = .a.c | .a.b | [line, style, anchor, alias, line_comment]", "[4,\"\",\"ab\",\"see\",\"\"]\n"), // conservative vs yq RHS copy: never leaks target style/comment
        (".a.al += \"!\" | .a.al | [line, style, anchor, alias, line_comment]", "[12,\"\",\"\",\"ab\",\"lcal\"]\n"),
        (".a.al |= . + \"!\" | .a.al | [line, style, anchor, alias, line_comment]", "[12,\"\",\"\",\"ab\",\"lcal\"]\n"),
        (".x = 9 | .a.al | . + \"!\" | [line, style, anchor, alias, line_comment]", "[12,\"\",\"\",\"ab\",\"lcal\"]\n"),
        (".x = 9 | [(.a.n | . + . | [line, alias]), (.a.n3 | . + . | [line, alias])]", "[[13,\"~\"],[14,\"\"]]\n"),
        (".a.al = \"new\" | .a.n = null | [(.a.al | [line, alias, line_comment]), (.a.n | [line, alias])]", "[[12,\"new\",\"lcal\"],[13,\"null\"]]\n"),
        (".a.al |= \"new\" | .a.al | [line, alias, line_comment]", "[12,\"new\",\"lcal\"]\n"),
        (".a * {\"al\": \"new\"} | .al | [line, alias, line_comment]", "[12,\"new\",\"lcal\"]\n"),
        (".a.d |= with_entries(.value = 9) | .a.d.e | [line, style, anchor, alias, line_comment]", "[8,\"\",\"ae\",\"9\",\"lce\"]\n"),
        (".a.d |= with_entries(.) | .a.d.e | [line, style, anchor, alias, line_comment]", "[8,\"single\",\"ae\",\"eee\",\"lce\"]\n"),
        (".a.ef |= reverse | .a.em *= {} | [(.a.ef | [line, style, anchor, line_comment]), (.a.em | [line, style, anchor, line_comment])]", "[[10,\"flow\",\"aef\",\"lcef\"],[11,\"flow\",\"\",\"lcem\"]]\n"),
        (".a.ef |= sort | .a.em *= {\"z\": 1} | [(.a.ef | [style, anchor]), (.a.em | [style, anchor])]", "[[\"flow\",\"aef\"],[\"\",\"\"]]\n"),
        (".a.ef = [] | .a.em.z = 1 | [(.a.ef | [style, anchor]), (.a.em | [style, anchor])]", "[[\"\",\"aef\"],[\"\",\"aem\"]]\n"),
        (".a.ef += [1] | .a.ef | [line, style, anchor, line_comment]", "[10,\"\",\"aef\",\"lcef\"]\n"),
        (".x = 9 | [(.a.d.e | key | [line, style, alias, head_comment]), (.a.d.e | key | . + \"z\" | [line, style, alias, head_comment]), (.a.d.e | key | . = \"z\" | [line, style, alias, head_comment])]", "[[8,\"single\",\"e\",\"he\"],[8,\"single\",\"ez\",\"he\"],[8,\"single\",\"z\",\"he\"]]\n"),
        (".x = 9 | .a.d.e | key | . = 9 | [line, style, alias, head_comment]", "[8,\"\",\"9\",\"he\"]\n"),
        (".x = 9 | .a.d.f | map(.) | [line, style]", "[0,\"flow\"]\n"),
        (".x = 9 | .a.d.e | (key + \"z\") | [line, style, alias, head_comment]", "[8,\"single\",\"ez\",\"he\"]\n"),
        (".a.d | . += {\"e\": 9} | .e | (key + \"z\") | [line, style, alias, head_comment]", "[8,\"single\",\"ez\",\"he\"]\n"),
        (".a.d | del(.f) | map([key, (key | line), (key | head_comment), style])", "[[\"e\",8,\"he\",\"single\"]]\n"),
        (".a.ef |= del(.[0]) | .a.ef | [line, style, anchor, line_comment]", "[10,\"\",\"aef\",\"lcef\"]\n"),
        ("delpaths([[\"a\",\"ef\",0]]) | .a.ef | [line, style, anchor, line_comment]", "[10,\"\",\"aef\",\"lcef\"]\n"),
        ("[(.a.d.f *+ [30] | [style, anchor]), (.a.d.f * [30] | [style, anchor]), (.a.d *+ {\"f\": [30]} | .f | [style, anchor])]", "[[\"flow\",\"af\"],[\"flow\",\"\"],[\"flow\",\"af\"]]\n"),
        (".a.d.f *=+ [30] | .a.num *= 2 | [(.a.d.f | [line, style, anchor, line_comment]), (.a.num | [line, style, anchor, line_comment])]", "[[9,\"flow\",\"af\",\"lcf\"],[15,\"\",\"anum\",\"lcn\"]]\n"),
        (".a + {\"z\": 1} | .z = 2 | .z | [line, style, anchor, line_comment]", "[0,\"\",\"\",\"\"]\n"),
        (".x = 9 | .a.d.f | reverse | [line, style, anchor, line_comment]", "[0,\"flow\",\"\",\"lcf\"]\n"),
        (".a.b = \"new\" | .a.c |= 9 | [(.a.b | [line, style, anchor, alias]), (.a.c | [line, style, anchor, alias])]", "[[4,\"single\",\"ab\",\"new\"],[5,\"\",\"ac\",\"9\"]]\n"),
        (".a.d = {\"e\": 9} | .a.d.e | [line, column, style, anchor, line_comment]", "[0,0,\"\",\"\",\"\"]\n"),
        (".a.d.f = [9] | .a.d.f[0] | [line, column, style, anchor, line_comment]", "[0,0,\"\",\"\",\"\"]\n"),
        (".a | del(.b) | .b = 9 | .new.x = 1 | [(.b | [line, style, anchor, (key | line)]), (.new.x | [line, style, anchor])]", "[[0,\"\",\"\",0],[0,\"\",\"\"]]\n"),
        ("del(.arr[0]) | .arr[] |= line | .arr", "[20,21]\n"),
        (".arr |= (del(.[0]) | .[] |= line) | .arr", "[20,21]\n"),
        ("del(.a.b) | .a.d[] |= [line, (key | line)] | .a.d", "{\"e\":[8,8],\"f\":[9,9]}\n"),
    ])?;
    check(MULTI, JSON, &[("del(.x) | .a.b | [line, style, line_comment]", "[2,\"single\",\"c1\"]\n[6,\"double\",\"c2\"]\n")])?;
    check("{\"x\":1,\"a\":{\"b\":\"hi\"}}", &["-p=json", "-o=json", "-I=0"], &[("del(.x) | .a.b | [line, style, anchor, line_comment]", "[0,\"\",\"\",\"\"]\n")])?;
    let (stdout, code) = run_jq_stdin(".a | del(.b) | .c | [line, style, anchor, line_comment]", "{\"a\":{\"b\":1,\"c\":\"hi\"}}", &["-c"])?;
    assert_eq!((code, stdout.as_str()), (0, "[0,\"\",\"\",\"\"]\n"));
    Ok(())
}
