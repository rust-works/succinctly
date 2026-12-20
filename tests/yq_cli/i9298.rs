//! #9298: an update whose target is a value yq computes (`(.m + {"a": 5}).a |= error("r")`) changes
//! nothing, but yq runs its filter on that value and raises what it raises. It exited 0 here.
//!
//! Every answer is yq v4.53.3's.

use anyhow::Result;

use crate::run_yq_stdin;

const DOC: &str = "m: {x: 1}\nl: [3, 4]\ns: ab\n";

#[test]
fn an_update_on_a_computed_value_raises_what_its_filter_raises_9298() -> Result<()> {
    for filter in [
        r#"(.m * {"a": 5}).a |= error("r")"#,
        r#"(.m + {"a": 5}).a += {}"#,
        r#"(.m.x + 1) |= error("r")"#,
        r#"(.m + {"a": 5}) |= . + 1"#,
        r#"(.l + [9])[0] |= error("r")"#,
        r#"(.m + {"a": {"b": 1}}).a[0] |= error("r")"#,
        r#"(.m + {"a": 5})["a"] |= error("r")"#,
        "(.l + [9]).a |= 9",
        r#"(.m | keys) |= error("r")"#,
        r#"(.m | to_entries)[0] |= error("r")"#,
        r#"(.m.x | tostring) |= error("r")"#,
        r#"(.l | sort) |= error("r")"#,
        r#"(.s | upcase) |= error("r")"#,
        r#"(.s | split("b")) |= error("r")"#,
        r#"("t") |= error("r")"#,
        r#"(-.m.x) |= error("r")"#,
        r#"(.m.x == 1) |= error("r")"#,
        r#"(.s, .m.x + 1) |= error("r")"#,
        r#"(.l[] + 1) |= error("r")"#,
        "(.l | length) += {}",
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.as_str(), code), ("", 1), "{filter}");
    }
    Ok(())
}

#[test]
fn an_update_on_a_computed_value_leaves_the_document_alone_9298() -> Result<()> {
    for (filter, expected) in [
        (
            r#"(.m + {"a": 5}).a |= . + 1"#,
            r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#,
        ),
        ("(.l + [9])[0] += 1", r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#),
        ("(.l + [9])[0] = 5", r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#),
        ("(.m.x + 1) |= 9", r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#),
        ("(.m | length) += 1", r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#),
        ("(.m.x + 1, .s) |= 9", r#"{"m":{"x":1},"l":[3,4],"s":9}"#),
        (
            "(.m.x + 1) |= select(. == 3)",
            r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#,
        ),
        ("(.l[] + 1) |= . + 1", r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#),
        (
            r#"(.m + {"a": 5})[0] |= error("r")"#,
            r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#,
        ),
        (
            r#"(.m + {"a": 5})["zz"] |= error("r")"#,
            r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#,
        ),
        (
            r#"(.m * {"a": 5})[0].b |= error("r")"#,
            r#"{"m":{"x":1},"l":[3,4],"s":"ab"}"#,
        ),
    ] {
        let (stdout, code) = run_yq_stdin(filter, DOC, &["-o=json", "-I=0"])?;
        assert_eq!((stdout.trim_end(), code), (expected, 0), "{filter}");
    }
    Ok(())
}
