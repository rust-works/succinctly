//! yq's `envsubst` (#4872): replace `$VAR`, `${VAR}` and the `${VAR:-default}` family in a string
//! with the environment, the way yq's `a8m/envsubst` does.
//!
//! Every rule below was captured from yq v4.53.3 against a fuzzed set of strings. `unterminated`
//! alone follows the states of `a8m/envsubst`'s lexer, and was fuzzed against yq the same way.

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
    let mut errors: Vec<String> = Vec::new();
    if let Some(end) = unterminated(&chars) {
        // The syntax error is reported first, then the variables found before it.
        substitute(&chars[..end], flags, lookup, &mut errors);
        let mut message = String::from("closing brace expected");
        if !flags.fail_fast {
            for error in &errors {
                message.push('\n');
                message.push_str(error);
            }
        }
        return Err(message);
    }
    let out = substitute(&chars, flags, lookup, &mut errors);
    if errors.is_empty() {
        Ok(out)
    } else {
        // `ff` reports the first only.
        errors.truncate(if flags.fail_fast { 1 } else { errors.len() });
        Err(errors.join("\n"))
    }
}

/// `chars` substituted, for a text [`unterminated`] accepts. What the flags forbid is added to
/// `errors`.
fn substitute(
    chars: &[char],
    flags: EnvsubstFlags,
    lookup: &dyn Fn(&str) -> Option<String>,
    errors: &mut Vec<String>,
) -> String {
    let mut out = String::with_capacity(chars.len());
    // Where scans for a `}` have been, see `operator_and_operand`.
    let mut seen: Vec<u8> = Vec::new();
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
                seen.resize(chars.len(), 0);
                let (rest, seen) = (&chars[i + 2..], &mut seen[i + 2..]);
                if let Some((consumed, value)) = braced(rest, seen, flags, lookup, errors) {
                    out.push_str(&value);
                    i += 2 + consumed;
                } else {
                    // No `}`, yet no error to yq (`${_`): text.
                    out.push('$');
                    i += 1;
                }
            }
            Some(&n) if is_name_char(n) => {
                let len = chars[i + 1..]
                    .iter()
                    .take_while(|&&c| is_name_char(c))
                    .count();
                let name: String = chars[i + 1..i + 1 + len].iter().collect();
                // A lone `$_` is text; `_` starts a longer name like any letter (#10293).
                if name == "_" {
                    out.push('$');
                    i += 1;
                } else {
                    out.push_str(&variable(&name, flags, lookup, errors));
                    i += 1 + len;
                }
            }
            _ => {
                out.push('$');
                i += 1;
            }
        }
    }
    out
}

/// The tokens of yq's lexer, as far as [`unterminated`] tells them apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Token {
    /// `${`.
    Open,
    Variable,
    /// The `}` of a `${`.
    Close,
    Other,
}

/// What yq's lexer is reading.
#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Text,
    /// Just after a `${` or a variable inside one.
    Operator,
    /// The rest of a `${...}`.
    Operand,
}

/// yq's lexer, without the token text.
struct Lexer<'a> {
    chars: &'a [char],
    pos: usize,
    /// Where the token not yet emitted starts, and the one emitted last.
    start: usize,
    last: usize,
    depth: usize,
    /// A `${` whose first token is still to come.
    opened: Option<usize>,
    /// A `${name` still waiting for its `}`.
    action: Option<usize>,
}

impl Lexer<'_> {
    fn emit(&mut self, token: Token) {
        let opened = self.opened.take();
        match token {
            Token::Variable => self.action = self.action.or(opened),
            Token::Close => self.action = None,
            Token::Open if self.action.is_none() => self.opened = Some(self.start),
            Token::Open | Token::Other => {}
        }
        self.last = self.start;
        self.start = self.pos;
    }

    /// The rest of a name. A lone `_` or `$_` is not emitted, and drops back to text even inside
    /// a `${`: that is why yq accepts `${_`.
    fn name(&mut self) -> State {
        self.pos += self.chars[self.pos..]
            .iter()
            .take_while(|&&c| is_name_char(c))
            .count();
        if matches!(self.chars[self.start..self.pos], ['_'] | ['$', '_']) {
            return State::Text;
        }
        self.emit(Token::Variable);
        if self.depth > 0 {
            State::Operator
        } else {
            State::Text
        }
    }
}

/// Whether yq answers `closing brace expected` for `chars` (#10287), and if so how much of it
/// still has its variables reported: up to the open `${name`, else up to where the `}` was missed.
///
/// A `${` is unterminated at a line break or the end of the text, and a `:` takes the character
/// after it, so `${:}` is too. yq never returns when a `${name` is still open at the end of the text
/// after a lone `$_`: that is refused here only with no `}` at all (`${a-$_`, not `${a-$_}`).
fn unterminated(chars: &[char]) -> Option<usize> {
    let mut lexer = Lexer {
        chars,
        pos: 0,
        start: 0,
        last: 0,
        depth: 0,
        opened: None,
        action: None,
    };
    let mut state = State::Text;
    loop {
        let next = chars.get(lexer.pos).copied();
        if state == State::Text {
            let Some(c) = next else {
                return lexer.action.filter(|&at| !chars[at..].contains(&'}'));
            };
            if c != '$' {
                lexer.pos += 1;
                continue;
            }
            if lexer.pos > lexer.start {
                lexer.emit(Token::Other);
            }
            lexer.pos += 1;
            match chars.get(lexer.pos) {
                Some('$') => {
                    lexer.start = lexer.pos;
                    lexer.pos += 1;
                    lexer.emit(Token::Other);
                }
                Some('{') => {
                    lexer.pos += 1;
                    lexer.depth += 1;
                    lexer.emit(Token::Open);
                    state = State::Operator;
                }
                Some(&n) if is_name_char(n) => state = lexer.name(),
                _ => {}
            }
            continue;
        }
        let c = match next {
            None | Some('\n' | '\r') => return Some(lexer.action.unwrap_or(lexer.pos)),
            Some(c) => c,
        };
        lexer.pos += 1;
        let nested = is_name_char(c) && chars[lexer.last..].starts_with(&['$', '{']);
        if c == '}' {
            lexer.depth = lexer.depth.saturating_sub(1);
            lexer.emit(Token::Close);
            state = State::Text;
        } else if nested || (c == '$' && state == State::Operand) {
            state = lexer.name();
        } else if state == State::Operator {
            match c {
                '+' | '-' | '=' => lexer.emit(Token::Other),
                ':' => {
                    if let Some(&taken) = chars.get(lexer.pos) {
                        lexer.pos += 1;
                        if matches!(taken, '+' | '-' | '=') {
                            lexer.emit(Token::Other);
                        }
                    }
                }
                _ => {}
            }
            state = State::Operand;
        } else {
            lexer.emit(Token::Other);
        }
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
    Unset,
    /// `:-` and `:=`: the operand when the variable is unset or empty.
    Empty,
    /// `+` and `:+`: the operand when the variable is set, else nothing.
    Set,
}

/// The operator `text` starts with, and its length.
fn operator_at(text: &[char]) -> Option<(usize, Operator)> {
    let (len, symbol) = match text {
        [':', symbol, ..] => (2, symbol),
        [symbol, ..] => (1, symbol),
        [] => return None,
    };
    match symbol {
        '+' => Some((len, Operator::Set)),
        '-' | '=' if len == 2 => Some((len, Operator::Empty)),
        '-' | '=' => Some((len, Operator::Unset)),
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
///
/// `seen` (as long as `rest`) marks the states earlier scans passed through. Where the walk goes
/// from a state does not depend on where it began, and a scan that found its `}` consumed every
/// position it marked, so reaching a marked state means no `}`: many unclosed `${_` on one line
/// are scanned once, not once each.
fn operator_and_operand(
    rest: &[char],
    seen: &mut [u8],
    mut pos: usize,
) -> Option<(usize, Option<Operator>, Option<Operand>)> {
    let mut operator = None;
    let mut operand = None;
    // Where the token being read and the one before it start.
    let mut token = pos;
    let mut previous = 0;
    let mut after_variable = true;
    loop {
        // The state is the position and the two flags, once no character is pending.
        if let Some(marks) = seen.get_mut(pos).filter(|_| token == pos) {
            let opens = rest[previous..].starts_with(&['$', '{']);
            let state = 1 << (u8::from(after_variable) | (u8::from(opens) << 1));
            if *marks & state != 0 {
                return None;
            }
            *marks |= state;
        }
        let c = match rest.get(pos) {
            None | Some('\n' | '\r') => return None,
            Some('}') => return Some((pos + 1, operator, operand)),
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
/// consumed (closing brace included) and what it stands for, or `None` with no `}` on its line.
fn braced(
    rest: &[char],
    seen: &mut [u8],
    flags: EnvsubstFlags,
    lookup: &dyn Fn(&str) -> Option<String>,
    errors: &mut Vec<String>,
) -> Option<(usize, String)> {
    // A leading blank or `#` is part of the name, as yq reads `${ FOO}` and `${#FOO}`. Whatever
    // follows the name that is not an operator is ignored, so `${FOO^^}` and `${FOO:1}` are `$FOO`.
    let rest_of_name = rest.iter().skip(1).take_while(|&&c| is_name_char(c));
    let name_len = 1 + rest_of_name.count();
    let name: String = rest[..name_len].iter().collect();
    let name = name.trim_end();
    let (consumed, operator, operand) = operator_and_operand(rest, seen, name_len)?;
    let value = lookup(name);
    let out = match (operator, operand, value) {
        (Some(Operator::Empty), Some(_), Some(value)) if !value.is_empty() => value,
        (Some(Operator::Empty), Some(operand), _)
        | (Some(Operator::Unset), Some(operand), None)
        | (Some(Operator::Set), Some(operand), Some(_)) => match operand {
            Operand::Variable(name) => variable(&name, flags, lookup, errors),
            Operand::Text(text) => text,
        },
        (Some(Operator::Set), Some(_), None) => String::new(),
        (_, _, value) => check(name, value, flags, errors),
    };
    Some((consumed, out))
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
            // #10293: a name may start with `_`.
            ("$_a.b", ".b"),
            ("$_1$__", ""),
            ("$_- $_.a $_ x", "$_- $_.a $_ x"),
            ("$_$FOO $_{A} $$_a", "$_bar $_{A} $_a"),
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
