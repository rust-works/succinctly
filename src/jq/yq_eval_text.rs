//! Which `eval` texts yq is certain to refuse, decided without running them (#10290).
//!
//! yq parses the text before it looks at its input, so a literal one it cannot parse raises over an
//! empty stream too. This crate's parser cannot decide that: it refuses texts yq accepts, since yq
//! turns an expression into postfix order and only checks that the operators find their operands
//! (`1 2 +` is `3`, `.a | min().b` runs). Two refusals of yq v4.53.3 are certain from the tokens:
//! brackets that do not pair up, and operators that outnumber their operands (`.a +`, `| .a`).
//! Anything else is left to the evaluation, as is a text with a token that may hold a bracket or an
//! operator: an escape, a comment, a tab (`.a<TAB>+` is one key) or an `env(..)` (`env(A()` runs).

use alloc::string::String;

/// What `eval` raises for a text that is no expression.
pub(super) const BAD_EXPRESSION: &str = "bad expression, please check expression syntax";

/// Whether yq refuses to parse `text`; `false` also when that is not certain.
pub(super) fn yq_refuses(text: &str) -> bool {
    if text.contains(['\\', '#', '\t']) || text.contains("env(") {
        return false;
    }
    let Some(text) = with_strings_emptied(text) else {
        return false;
    };
    let count = |bracket: char| text.matches(bracket).count();
    if count('(') != count(')') || count('[') != count(']') || count('{') != count('}') {
        return true;
    }
    let (mut operands, mut operators) = (0usize, 0usize);
    for word in text.split([' ', '\n']).filter(|w| !w.is_empty()) {
        if BINARY_OPERATORS.contains(&word) {
            operators += 1;
        } else if is_operand(word) {
            operands += 1;
        } else {
            return false;
        }
    }
    // Each operator takes two nodes and leaves one. A step yq joins by itself (`.a .b`) adds one
    // more operator, never an operand.
    operators > 0 && operators >= operands
}

/// `text` with every string literal written `""`, `None` where a quote may not open or close one
/// (yq's path token takes a quote: `.a"b` is one key).
fn with_strings_emptied(text: &str) -> Option<String> {
    let mut plain = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('"') {
        plain.push_str(&rest[..at]);
        if !plain.is_empty() && !plain.ends_with([' ', '\n', '(', '[', '{', ',', ':', ';', '|']) {
            return None;
        }
        let quoted = &rest[at + 1..];
        let end = quoted.find('"')?;
        plain.push_str("\"\"");
        rest = &quoted[end + 1..];
    }
    plain.push_str(rest);
    Some(plain)
}

/// yq's operators between two nodes, each a word of its own.
const BINARY_OPERATORS: [&str; 21] = [
    "+", "-", "*", "/", "%", "|", ",", "==", "!=", "<", ">", "<=", ">=", "//", "and", "or", "=",
    "|=", "+=", "-=", "*=",
];

/// Whether `word` is one node to yq's operators: a scalar, a variable, or a path of plain steps.
fn is_operand(word: &str) -> bool {
    let is_name = |name: &str| {
        name.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
            && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
    };
    let is_step = |step: &str| match step.split_once('[') {
        Some((name, bracket)) => {
            is_name(name)
                && bracket
                    .strip_suffix(']')
                    .is_some_and(|index| index.chars().all(|c| c.is_ascii_digit()))
        }
        None => is_name(step),
    };
    if matches!(word, "." | "\"\"" | "true" | "false" | "null") {
        return true;
    }
    if let Some(name) = word.strip_prefix('$') {
        return is_name(name);
    }
    if let Some(steps) = word.strip_prefix('.') {
        return steps.split('.').all(is_step);
    }
    let digits = word.strip_prefix('-').unwrap_or(word);
    !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Every row is captured from yq v4.53.3 over an empty stream.
    #[test]
    fn test_yq_refuses_only_what_is_certain_10290() {
        for text in [
            ".a +",
            "+ .a",
            "| .a",
            ".a |",
            ".a.b[] |",
            ".a[0] ==",
            "1 | | 2",
            "$x and",
            "-1 *",
            "\"s\" //",
            "\"a b\" ,\n",
            "(",
            ")",
            "[1",
            "{\"a\": 1",
            "((.a)",
            "\")\" | (",
            ". |",
        ] {
            assert!(yq_refuses(text), "`{text}`");
        }
        for text in [
            // yq accepts these, some of which this crate's parser refuses.
            "",
            " ",
            "1 2 +",
            ".a | min().b",
            ".a -1 *",
            "\"(\"",
            "\"s\"2 +",
            "# (",
            "\"\\\"(\"",
            ".a\t+",
            "env(A()",
            "env(A[)",
            "strenv(A])",
            ".a[]",
            ".a[0].b",
            "$x",
            // yq refuses these, and the tokens alone do not make it certain.
            "\"a b\"\t,\n",
            "1 2",
            ".a .b +",
            ".a | . +",
            ".a\"(",
            "zzz",
            "\"a",
            "select(.a ==)",
            ".a[x] +",
            ".1 +",
            "- +",
            "$ +",
            ".a[0 +]",
        ] {
            assert!(!yq_refuses(text), "`{text}`");
        }
    }
}
