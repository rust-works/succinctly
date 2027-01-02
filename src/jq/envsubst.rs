//! yq's `envsubst` (#4872): replace `$VAR`, `${VAR}` and the `${VAR:-default}` family in a string
//! with the environment, the way yq's `a8m/envsubst` does.
//!
//! Every rule below was captured from yq v4.53.3 against a fuzzed set of strings, not read from
//! the Go source.

#[cfg(not(test))]
use alloc::{string::String, vec::Vec};
#[cfg(test)]
use std::{string::String, vec::Vec};

/// The `envsubst(nu)`, `envsubst(ne)` and `envsubst(ff)` flags (`yq`'s `NoUnset`, `NoEmpty`,
/// `FailFast`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct EnvsubstFlags {
    /// `nu`: an unset variable is an error.
    pub no_unset: bool,
    /// `ne`: a variable that is set but empty is an error.
    pub no_empty: bool,
    /// `ff`: stop at the first error instead of reporting every one.
    pub fail_fast: bool,
}

/// `input` with its variables replaced by what `lookup` answers (`None` is unset).
///
/// An error is the messages of every unset/empty variable the flags forbid, one per line (or just
/// the first with `fail_fast`), or a syntax error.
pub(crate) fn envsubst(
    input: &str,
    flags: EnvsubstFlags,
    lookup: &dyn Fn(&str) -> Option<String>,
) -> Result<String, String> {
    let chars: Vec<char> = input.chars().collect();
    let mut out = String::with_capacity(input.len());
    let mut errors: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c != '$' {
            out.push(c);
            i += 1;
            continue;
        }
        match chars.get(i + 1) {
            Some('$') => {
                out.push('$');
                i += 2;
            }
            // `${` not followed by a name (`${-}`, `${@}`, `${.}`) is text.
            Some('{')
                if !chars
                    .get(i + 2)
                    .is_some_and(|&n| is_alnum(n) || matches!(n, '_' | ' ' | '#')) =>
            {
                out.push('$');
                i += 1;
            }
            Some('{') => {
                let (consumed, value) = match braced(&chars[i + 2..], flags, lookup, &mut errors) {
                    Ok(done) => done,
                    // A syntax error is reported first, then the variables found before it.
                    Err(mut message) => {
                        if !flags.fail_fast {
                            for error in &errors {
                                message.push('\n');
                                message.push_str(error);
                            }
                        }
                        return Err(message);
                    }
                };
                out.push_str(&value);
                i += 2 + consumed;
            }
            Some(&n) if is_alnum(n) => {
                let len = chars[i + 1..]
                    .iter()
                    .take_while(|&&c| is_name_char(c))
                    .count();
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                out.push_str(&variable(&name, flags, lookup, &mut errors));
                i += 1 + len;
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    if errors.is_empty() {
        Ok(out)
    } else {
        // `ff` reports the first only (the whole text is still scanned: yq finds a syntax error
        // before it substitutes anything, so one later in the text outranks an earlier variable).
        errors.truncate(if flags.fail_fast { 1 } else { errors.len() });
        Err(errors.join("\n"))
    }
}

/// A letter or digit, or `_`, for the characters after a name's first (Go's `unicode.IsLetter`/
/// `IsDigit`; non-ASCII digits other than `Nd` are not told apart).
fn is_name_char(c: char) -> bool {
    is_alnum(c) || c == '_'
}

fn is_alnum(c: char) -> bool {
    c.is_ascii_alphanumeric() || (!c.is_ascii() && c.is_alphabetic())
}

/// A plain variable: its value, or "" and the errors the flags ask for.
fn variable(
    name: &str,
    flags: EnvsubstFlags,
    lookup: &dyn Fn(&str) -> Option<String>,
    errors: &mut Vec<String>,
) -> String {
    check(name, lookup(name), flags, errors)
}

/// [`variable`] for a value already looked up.
fn check(
    name: &str,
    value: Option<String>,
    flags: EnvsubstFlags,
    errors: &mut Vec<String>,
) -> String {
    match value {
        None => {
            if flags.no_unset {
                errors.push(variable_error(name, "not set"));
            }
            String::new()
        }
        Some(v) if v.is_empty() => {
            if flags.no_empty {
                errors.push(variable_error(name, "set but empty"));
            }
            v
        }
        Some(v) => v,
    }
}

fn variable_error(name: &str, what: &str) -> String {
    let mut message = String::from("variable ${");
    message.push_str(name);
    message.push_str("} ");
    message.push_str(what);
    message
}

/// What decides between a variable and its operand in `${X:-d}`.
#[derive(Clone, Copy)]
enum Operator {
    /// `-` and `=`: the operand when the variable is unset.
    IfUnset,
    /// `:-` and `:=`: the operand when the variable is unset or empty.
    IfEmpty,
    /// `+` and `:+`: the operand when the variable is set, else nothing.
    IfSet,
}

/// The operator `text` starts with, and its length.
fn operator_at(text: &[char]) -> Option<(usize, Operator)> {
    let (len, symbol) = match text {
        [':', symbol, ..] => (2, symbol),
        [symbol, ..] => (1, symbol),
        [] => return None,
    };
    match symbol {
        '+' => Some((len, Operator::IfSet)),
        '-' | '=' if len == 2 => Some((len, Operator::IfEmpty)),
        '-' | '=' => Some((len, Operator::IfUnset)),
        _ => None,
    }
}

/// The `d` of `${X:-d}`.
enum Operand {
    /// A lone `$Y`, by name.
    Variable(String),
    /// Anything else, as written: yq substitutes nothing in it.
    Text(String),
}

/// What follows the name in a `${...}`, from `pos`: the position after the closing brace, the
/// operator and the operand (#10204).
///
/// This is yq's token stream, oddities included. A `$Y` is a variable only until the first plain
/// text, which then takes everything up to the `}` literally and replaces the variable
/// (`${X:-$Y.z}` is `.z`). After a variable an operator may follow, which replaces the one before it
/// (`${X:-$Y+z}` is `${X+z}`), or else one character (two after a `:`) is read as the start of the
/// next token, and lost if the `}` comes first (`${X:-a$Y/}` is `a$Y`).
fn operator_and_operand(
    rest: &[char],
    mut pos: usize,
) -> Result<(usize, Option<Operator>, Option<Operand>), String> {
    let mut operator = None;
    let mut operand = None;
    // Where the token being read and the one before it start.
    let mut token = pos;
    let mut previous = 0;
    let mut after_variable = true;
    loop {
        let c = match rest.get(pos) {
            None | Some('\n' | '\r') => return Err(String::from("closing brace expected")),
            Some('}') => return Ok((pos + 1, operator, operand)),
            Some(&c) => c,
        };
        if after_variable {
            after_variable = false;
            if let Some((len, found)) = operator_at(&rest[pos..]) {
                pos += len;
                if let Some(Operand::Text(text)) = &mut operand {
                    text.extend(&rest[token..pos]);
                } else {
                    operator = Some(found);
                }
                previous = token;
                token = pos;
            } else {
                pos += if c == ':' { 2 } else { 1 };
            }
            continue;
        }
        // The name of a nested `${Y` is a variable of its own, after the one its `$` was.
        let nested = is_name_char(c) && rest[previous..].starts_with(&['$', '{']);
        pos += 1;
        if c == '$' || nested {
            pos += rest[pos..].iter().take_while(|&&c| is_name_char(c)).count();
        }
        let text: String = rest[token..pos].iter().collect();
        // yq never returns for most operands holding a lone `$_`: it is text here.
        after_variable = (c == '$' || nested) && !matches!(text.as_str(), "_" | "$_");
        operand = Some(match operand {
            Some(Operand::Text(mut before)) => {
                before.push_str(&text);
                Operand::Text(before)
            }
            _ if after_variable => {
                Operand::Variable(String::from(text.strip_prefix('$').unwrap_or(&text)))
            }
            _ => Operand::Text(text),
        });
        previous = token;
        token = pos;
    }
}

/// The `${...}` after its `${`, which a name's first character follows: how many characters it
/// consumed (closing brace included) and what it stands for.
fn braced(
    rest: &[char],
    flags: EnvsubstFlags,
    lookup: &dyn Fn(&str) -> Option<String>,
    errors: &mut Vec<String>,
) -> Result<(usize, String), String> {
    // A leading blank or `#` is part of the name, as yq reads `${ FOO}` and `${#FOO}`. Whatever
    // follows the name that is not an operator is ignored, so `${FOO^^}` and `${FOO:1}` are `$FOO`.
    let rest_of_name = rest.iter().skip(1).take_while(|&&c| is_name_char(c));
    let name_len = 1 + rest_of_name.count();
    let name: String = rest[..name_len].iter().collect();
    let name = name.trim_end();
    let (consumed, operator, operand) = operator_and_operand(rest, name_len)?;
    let value = lookup(name);
    let out = match (operator, operand, value) {
        (Some(Operator::IfEmpty), Some(_), Some(value)) if !value.is_empty() => value,
        (Some(Operator::IfEmpty), Some(operand), _)
        | (Some(Operator::IfUnset), Some(operand), None)
        | (Some(Operator::IfSet), Some(operand), Some(_)) => match operand {
            Operand::Variable(name) => variable(&name, flags, lookup, errors),
            Operand::Text(text) => text,
        },
        (Some(Operator::IfSet), Some(_), None) => String::new(),
        (_, _, value) => check(name, value, flags, errors),
    };
    Ok((consumed, out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(input: &str, flags: EnvsubstFlags) -> Result<String, String> {
        envsubst(input, flags, &|name| match name {
            "FOO" => Some("bar".to_string()),
            "EMPTY" => Some(String::new()),
            "SP" => Some("a b".to_string()),
            _ => None,
        })
    }

    /// Every row is yq v4.53.3's answer (see the CLI test for the full table).
    #[test]
    fn substitutes_the_forms_yq_does_4872() {
        let none = EnvsubstFlags::default();
        for (input, expected) in [
            ("$FOO", "bar"),
            ("${FOO}x", "barx"),
            ("$FOOx", ""),
            ("x$FOO.bar", "xbar.bar"),
            ("${MISSING:-def}", "def"),
            ("${EMPTY:-def}", "def"),
            ("${EMPTY-def}", ""),
            ("${MISSING-def}", "def"),
            ("${MISSING:=def}", "def"),
            ("${FOO:+alt}", "alt"),
            ("${EMPTY:+alt}", "alt"),
            ("${MISSING:+alt}", ""),
            ("$$FOO", "$FOO"),
            ("$$", "$"),
            ("$ FOO", "$ FOO"),
            ("a$", "a$"),
            ("${FOO^^}", "bar"),
            ("${FOO:1}", "bar"),
            ("${-}", "${-}"),
            ("${}", "${}"),
            ("$_", "$_"),
            ("${SP}", "a b"),
            // #10204: an operand is a lone variable or literal text.
            ("${MISSING:-$FOO}", "bar"),
            ("${MISSING:-/home/$FOO} t", "/home/$FOO t"),
            ("${MISSING:-a$$b}", "a$$b"),
            ("${MISSING:-$FOO.x}", ".x"),
            ("${FOO:-$SP+x}", "x"),
            ("${MISSING:-a$FOO/}", "a$FOO"),
            ("${MISSING:-$_}", "$_"),
        ] {
            assert_eq!(run(input, none).as_deref(), Ok(expected), "{input:?}");
        }
        assert_eq!(
            run("${FOO", none),
            Err("closing brace expected".to_string())
        );

        // The syntax error comes first, then what was found before it (yq lists both).
        let nu = EnvsubstFlags {
            no_unset: true,
            ..none
        };
        assert_eq!(
            run("$MISSING ${FOO", nu),
            Err("closing brace expected\nvariable ${MISSING} not set".to_string())
        );
        assert_eq!(
            run(
                "$MISSING ${FOO",
                EnvsubstFlags {
                    fail_fast: true,
                    ..nu
                }
            ),
            Err("closing brace expected".to_string())
        );
    }

    #[test]
    fn the_flags_make_unset_and_empty_variables_errors_4872() {
        let nu = EnvsubstFlags {
            no_unset: true,
            ..Default::default()
        };
        let ne = EnvsubstFlags {
            no_empty: true,
            ..Default::default()
        };
        let both = EnvsubstFlags {
            no_unset: true,
            no_empty: true,
            fail_fast: false,
        };
        let first = EnvsubstFlags {
            fail_fast: true,
            ..both
        };
        assert_eq!(
            run("$MISSING", nu),
            Err("variable ${MISSING} not set".to_string())
        );
        assert_eq!(run("$EMPTY", nu).as_deref(), Ok(""));
        assert_eq!(
            run("$EMPTY", ne),
            Err("variable ${EMPTY} set but empty".to_string())
        );
        assert_eq!(
            run("${EMPTY-d}", ne),
            Err("variable ${EMPTY} set but empty".to_string())
        );
        assert_eq!(run("${EMPTY:-d}", ne).as_deref(), Ok("d"));
        assert_eq!(
            run("$EMPTY$MISSING", both),
            Err("variable ${EMPTY} set but empty\nvariable ${MISSING} not set".to_string())
        );
        assert_eq!(
            run("$EMPTY$MISSING", first),
            Err("variable ${EMPTY} set but empty".to_string())
        );
    }
}
