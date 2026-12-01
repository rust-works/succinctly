//! #8266: yq's `omit` on a sequence keeps item `i` unless a listed node equals the `!!int` node
//! spelled `i` (`recursiveNodeEqual`), so an alias in the list matches nothing, and it leaves an
//! alias node alone, so `omit` on a sequence reached through an alias keeps every item.
//! Every row is a live yq v4.53.3 capture.

use anyhow::Result;

use crate::{run_jq_stdin, run_yq_stdin};

const JSON: &[&str] = &["-o=json", "-I0"];

const DOC: &str = "s: [a, b, c]\ni: [&a 1, *a]\nbase: &b [p, q, r]\nr: *b\nl: [*a]\n";

/// A key that is an alias node matches no index; the anchored node it stands for still does.
#[test]
fn an_alias_key_matches_no_index_8266() -> Result<()> {
    for (filter, expected) in [
        (".i[1] as $k | .s | omit([$k])", "[\"a\",\"b\",\"c\"]\n"),
        (".i[1] as $k | .s | omit([($k)])", "[\"a\",\"b\",\"c\"]\n"),
        (".i[0] as $k | .s | omit([$k])", "[\"a\",\"c\"]\n"),
        (".l as $k | .s | omit($k)", "[\"a\",\"b\",\"c\"]\n"),
        (".i as $k | .s | omit($k)", "[\"a\",\"c\"]\n"),
        (".i as $l | .s | omit([$l[1]])", "[\"a\",\"b\",\"c\"]\n"),
        (".i as $l | .s | omit([$l[0]])", "[\"a\",\"c\"]\n"),
        (
            ".i as $l | 1 as $j | .s | omit([$l[$j]])",
            "[\"a\",\"b\",\"c\"]\n",
        ),
        // A key computed from the variable is no node of the document's: unchanged.
        (
            ".i[1] as $k | .s | omit([$k | tostring])",
            "[\"a\",\"b\",\"c\"]\n",
        ),
        (".s | omit([.[0]])", "[\"a\",\"b\",\"c\"]\n"),
        (".s | omit([1, 2])", "[\"a\"]\n"),
    ] {
        let got = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// An index into a variable keeps the node however it is spelled: `$l[1]`, which yq mode parses
/// as the bracket alone in a pipe of one stage (#8053), and the dotted and piped forms.
#[test]
fn an_index_into_a_variable_keeps_the_node_8266() -> Result<()> {
    let doc = "s: [a, b, c]\ni: [&a 1, *a]\nl: [*a]\nm: {k: [&z 0, *z, *a]}\n";
    let (all, without_a, without_b) = (
        "[\"a\",\"b\",\"c\"]\n",
        "[\"b\",\"c\"]\n",
        "[\"a\",\"c\"]\n",
    );
    for (filter, expected) in [
        (".i as $l | .s | omit([($l)[1]])", all),
        (".i as $l | .s | omit([($l[1])])", all),
        (".i as $l | .s | omit([$l[-1]])", all),
        (".l as $l | .s | omit([$l[0]])", all),
        (".i as $l | .s | omit([$l.[1]])", all),
        (".i as $l | .s | omit([$l.[0]])", without_b),
        (".i as $l | 1 as $j | .s | omit([$l.[$j]])", all),
        (".i as $l | .s | omit([$l | .[1]])", all),
        (".i as $l | .s | omit([($l | .[1])])", all),
        (".i as $l | .s | omit([($l | .[0])])", without_b),
        (".i[1] as $k | .s | omit([[$k][0]])", all),
        // Two brackets in a row, each a pipe of one stage.
        (".m as $m | .s | omit([$m[\"k\"][0]])", without_a),
        (".m as $m | .s | omit([$m[\"k\"][1]])", all),
        (".m as $m | .s | omit([$m[\"k\"][2]])", all),
        (".m as $m | .s | omit([$m.k[1]])", all),
        (".m as $m | .s | omit([$m.k.[0]])", without_a),
        // A list of more than the variable's node, and a sum over it.
        (".i as $l | .s | omit([$l[0], 2])", "[\"a\"]\n"),
        (".i as $l | .s | omit([$l[0] + 2])", all),
    ] {
        let got = run_yq_stdin(filter, doc, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    Ok(())
}

/// yq's `omit` leaves an alias node alone, whatever it lists.
#[test]
fn omit_on_an_alias_keeps_every_item_8266() -> Result<()> {
    for (filter, expected) in [
        (".r | omit([0])", "[\"p\",\"q\",\"r\"]\n"),
        (".i[1] as $k | .r | omit([$k])", "[\"p\",\"q\",\"r\"]\n"),
        (".r | omit([0]) | . style=\"flow\"", "[\"p\",\"q\",\"r\"]\n"),
        // Not an alias: the item goes.
        (".base | omit([0])", "[\"q\",\"r\"]\n"),
        (".l | omit([0])", "[]\n"),
    ] {
        let got = run_yq_stdin(filter, DOC, JSON)?;
        assert_eq!(got, (expected.to_string(), 0), "{filter}");
    }
    // The keys are still evaluated, and raise.
    let (_, code) = run_yq_stdin(".r | omit(error(\"x\"))", DOC, JSON)?;
    assert_eq!(code, 1);
    Ok(())
}

/// jq mode keeps its own index rule (a negative index wraps).
#[test]
fn jq_mode_is_unchanged_8266() -> Result<()> {
    let got = run_jq_stdin(".s | omit([-1])", "{\"s\":[\"a\",\"b\",\"c\"]}", &["-c"])?;
    assert_eq!(got, ("[\"a\",\"b\"]\n".to_string(), 0));
    Ok(())
}
