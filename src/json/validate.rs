//! Strict JSON validator according to RFC 8259.
//!
//! This module provides a fast, scalar JSON validator that performs strict
//! validation according to RFC 8259. Unlike the semi-indexing parser, this
//! validator checks all aspects of JSON validity including:
//!
//! - Structural syntax (braces, brackets, colons, commas)
//! - String escape sequences (including surrogate pairs)
//! - Number format (no leading zeros, no leading plus, etc.)
//! - UTF-8 validity
//! - No trailing content after root value
//!
//! # Example
//!
//! ```
//! use succinctly::json::validate::{Validator, ValidationError};
//!
//! let input = br#"{"name": "Alice", "age": 30}"#;
//! let mut validator = Validator::new(input);
//! assert!(validator.validate().is_ok());
//!
//! let invalid = br#"{"name": "Alice",}"#; // trailing comma
//! let mut validator = Validator::new(invalid);
//! assert!(validator.validate().is_err());
//! ```

#[cfg(not(test))]
use alloc::string::String;
#[cfg(not(test))]
use alloc::vec::Vec;

use core::fmt;

/// Position information for error reporting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Position {
    /// Byte offset (0-indexed).
    pub offset: usize,
    /// Line number (1-indexed).
    pub line: usize,
    /// Column number (1-indexed, in bytes not characters).
    pub column: usize,
}

impl fmt::Display for Position {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "line {}, column {} (offset {})",
            self.line, self.column, self.offset
        )
    }
}

/// Kinds of validation errors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ValidationErrorKind {
    // Structural errors
    /// Expected a specific character but found something else.
    UnexpectedCharacter { expected: &'static str, found: char },
    /// Unexpected end of input.
    UnexpectedEof { expected: &'static str },
    /// Extra content after the root JSON value.
    TrailingContent,

    // String errors
    /// String was not closed before end of input.
    UnclosedString,
    /// Invalid escape sequence in string.
    InvalidEscape { sequence: char },
    /// Invalid unicode escape sequence.
    InvalidUnicodeEscape { reason: &'static str },
    /// Unpaired surrogate in unicode escape.
    UnpairedSurrogate { codepoint: u16 },
    /// Unescaped control character in string.
    ControlCharacter { byte: u8 },

    // Number errors
    /// Number has leading zero (e.g., 01, 007).
    LeadingZero,
    /// Number has leading plus sign.
    LeadingPlus,
    /// Invalid number format.
    InvalidNumber { reason: &'static str },

    // Other errors
    /// Invalid keyword (not null, true, or false).
    InvalidKeyword { found: String },
    /// Invalid UTF-8 sequence.
    InvalidUtf8,
    /// Container nesting depth exceeded the limit.
    NestingTooDeep { limit: usize },
}

impl fmt::Display for ValidationErrorKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::UnexpectedCharacter { expected, found } => {
                write!(f, "expected {expected}, found {found:?}")
            }
            Self::UnexpectedEof { expected } => {
                write!(f, "unexpected end of input, expected {expected}")
            }
            Self::TrailingContent => write!(f, "trailing content after JSON value"),
            Self::UnclosedString => write!(f, "unclosed string"),
            Self::InvalidEscape { sequence } => {
                write!(f, "invalid escape sequence '\\{sequence}'")
            }
            Self::InvalidUnicodeEscape { reason } => {
                write!(f, "invalid unicode escape: {reason}")
            }
            Self::UnpairedSurrogate { codepoint } => {
                write!(f, "unpaired surrogate \\u{codepoint:04X}")
            }
            Self::ControlCharacter { byte } => {
                write!(f, "unescaped control character 0x{byte:02X}")
            }
            Self::LeadingZero => write!(f, "leading zeros not allowed in numbers"),
            Self::LeadingPlus => write!(f, "leading plus sign not allowed in numbers"),
            Self::InvalidNumber { reason } => write!(f, "invalid number: {reason}"),
            Self::InvalidKeyword { found } => {
                write!(
                    f,
                    "invalid keyword '{found}' (expected null, true, or false)"
                )
            }
            Self::InvalidUtf8 => write!(f, "invalid UTF-8 sequence"),
            Self::NestingTooDeep { limit } => {
                write!(f, "nesting depth exceeds limit of {limit}")
            }
        }
    }
}

/// A JSON validation error with position information.
///
/// `PartialEq`/`Eq` make the whole error comparable, so differential tests can
/// assert byte-for-byte agreement on *which* error is reported and *where*,
/// rather than merely that validation failed. Both fields already derived them.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ValidationError {
    /// The kind of error.
    pub kind: ValidationErrorKind,
    /// Position where the error occurred.
    pub position: Position,
}

impl fmt::Display for ValidationError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} at {}", self.kind, self.position)
    }
}

#[cfg(feature = "std")]
impl std::error::Error for ValidationError {}

/// Maximum nesting depth for containers (objects and arrays).
///
/// Bounds call-stack growth in the mutually recursive `validate_value` →
/// `validate_object`/`validate_array` cycle so deeply nested input fails with
/// [`ValidationErrorKind::NestingTooDeep`] instead of overflowing the stack.
/// Matches the YAML parser's cap and keeps depth-100 documents (pinned by
/// `tests/deep_nesting_valid_tests.rs`) valid.
pub(crate) const MAX_NESTING_DEPTH: usize = 128;

/// A strict JSON validator with position tracking.
///
/// Uses recursive descent parsing to validate JSON according to RFC 8259.
pub struct Validator<'a> {
    input: &'a [u8],
    offset: usize,
    line: usize,
    column: usize,
    /// Current container nesting depth, capped at [`MAX_NESTING_DEPTH`].
    nesting_depth: usize,
    /// Whether to accept the number and escape spellings real jq accepts
    /// but RFC 8259 does not -- see [`validate_jq_lenient`].
    jq_lenient: bool,
    /// The deepest container nesting accepted, [`MAX_NESTING_DEPTH`] unless
    /// [`with_max_depth`](Self::with_max_depth) raised it.
    max_depth: usize,
    /// The deepest container nesting entered so far.
    deepest: usize,
}

impl<'a> Validator<'a> {
    /// Create a new validator for the given input.
    pub fn new(input: &'a [u8]) -> Self {
        Self {
            input,
            offset: 0,
            line: 1,
            column: 1,
            nesting_depth: 0,
            jq_lenient: false,
            max_depth: MAX_NESTING_DEPTH,
            deepest: 0,
        }
    }

    /// The deepest container nesting the walk has entered (0 before it runs).
    #[must_use]
    pub fn deepest(&self) -> usize {
        self.deepest
    }

    /// This validator, with containers allowed to nest `max_depth` deep instead of
    /// `MAX_NESTING_DEPTH` (#5688). The caller owns the stack that depth costs: the walk
    /// recurses once per level.
    #[must_use]
    pub fn with_max_depth(mut self, max_depth: usize) -> Self {
        self.max_depth = max_depth;
        self
    }

    /// This validator, switched to jq's own accept-set for numbers and
    /// unicode escapes -- see [`validate_jq_lenient`] for the exact rules
    /// and why they live here rather than in a text-rewriting pre-pass.
    #[must_use]
    pub fn jq_lenient(mut self) -> Self {
        self.jq_lenient = true;
        self
    }

    /// Validate the entire input as JSON.
    ///
    /// Returns `Ok(())` if the input is valid JSON, or an error with position
    /// information if validation fails.
    pub fn validate(&mut self) -> Result<(), ValidationError> {
        self.skip_whitespace();

        if self.is_eof() {
            return Err(self.error(ValidationErrorKind::UnexpectedEof {
                expected: "JSON value",
            }));
        }

        self.validate_value()?;
        self.skip_whitespace();

        if !self.is_eof() {
            return Err(self.error(ValidationErrorKind::TrailingContent));
        }

        Ok(())
    }

    /// Validate a JSON value (object, array, string, number, or keyword).
    fn validate_value(&mut self) -> Result<(), ValidationError> {
        // #2877: decNumber's special values (`nan`, `sNaN12`, `-Infinity`,
        // `+inf`) are numbers in jq's accept-set. Decided ahead of the
        // dispatch below because they share first bytes with other arms --
        // `nan` with `null`, `-inf` with a negative number -- and only in
        // lenient mode, so strict mode's grammar is untouched.
        if self.jq_lenient {
            if let Some(len) = self.special_number_len() {
                for _ in 0..len {
                    self.advance();
                }
                return Ok(());
            }
        }
        match self.peek() {
            Some(b'{') => self.validate_object(),
            Some(b'[') => self.validate_array(),
            Some(b'"') => self.validate_string(),
            Some(b'-' | b'0'..=b'9') => self.validate_number(),
            // #2052: an elided integer part (`.5`) starts a number only in
            // jq's accept-set; RFC 8259 has no value starting with `.`, so
            // strict mode keeps falling through to the error arm below.
            Some(b'.') if self.jq_lenient => self.validate_number(),
            // #2877: a leading `+` likewise -- `validate_number` peels it
            // exactly as it peels `-`, so `+X` is accepted iff `X` is,
            // a bare trailing dot included (`+5.`, #6052).
            Some(b'+') if self.jq_lenient => self.validate_number(),
            Some(b't' | b'f' | b'n') => self.validate_keyword(),
            Some(b'+') => Err(self.error(ValidationErrorKind::LeadingPlus)),
            Some(_) => Err(self.error(ValidationErrorKind::UnexpectedCharacter {
                expected: "JSON value",
                found: crate::text::utf8::decode_char_at(self.input, self.offset),
            })),
            None => Err(self.error(ValidationErrorKind::UnexpectedEof {
                expected: "JSON value",
            })),
        }
    }

    /// Enter a nested container, erroring past [`MAX_NESTING_DEPTH`].
    ///
    /// Callers must decrement `nesting_depth` when the container's frame
    /// exits so sibling containers do not accumulate depth.
    #[inline]
    fn enter_nested(&mut self) -> Result<(), ValidationError> {
        if self.nesting_depth >= self.max_depth {
            return Err(self.error(ValidationErrorKind::NestingTooDeep {
                limit: self.max_depth,
            }));
        }
        self.nesting_depth += 1;
        self.deepest = self.deepest.max(self.nesting_depth);
        Ok(())
    }

    /// Validate a JSON object.
    fn validate_object(&mut self) -> Result<(), ValidationError> {
        self.enter_nested()?;
        let result = self.validate_object_inner();
        self.nesting_depth -= 1;
        result
    }

    fn validate_object_inner(&mut self) -> Result<(), ValidationError> {
        self.advance(); // consume '{'
        self.skip_whitespace();

        // Empty object
        if self.peek() == Some(b'}') {
            self.advance();
            return Ok(());
        }

        loop {
            // Expect string key
            if self.peek() != Some(b'"') {
                return Err(self.error(ValidationErrorKind::UnexpectedCharacter {
                    expected: "string key",
                    found: crate::text::utf8::decode_char_at(self.input, self.offset),
                }));
            }
            self.validate_string()?;
            self.skip_whitespace();

            // Expect colon
            if self.peek() != Some(b':') {
                return Err(self.error(ValidationErrorKind::UnexpectedCharacter {
                    expected: "':'",
                    found: crate::text::utf8::decode_char_at(self.input, self.offset),
                }));
            }
            self.advance();
            self.skip_whitespace();

            // Expect value
            self.validate_value()?;
            self.skip_whitespace();

            // Expect comma or closing brace
            match self.peek() {
                Some(b',') => {
                    self.advance();
                    self.skip_whitespace();
                    // Check for trailing comma
                    if self.peek() == Some(b'}') {
                        return Err(self.error(ValidationErrorKind::UnexpectedCharacter {
                            expected: "string key",
                            found: '}',
                        }));
                    }
                }
                Some(b'}') => {
                    self.advance();
                    return Ok(());
                }
                Some(_) => {
                    return Err(self.error(ValidationErrorKind::UnexpectedCharacter {
                        expected: "',' or '}'",
                        found: crate::text::utf8::decode_char_at(self.input, self.offset),
                    }));
                }
                None => {
                    return Err(self.error(ValidationErrorKind::UnexpectedEof {
                        expected: "',' or '}'",
                    }));
                }
            }
        }
    }

    /// Validate a JSON array.
    fn validate_array(&mut self) -> Result<(), ValidationError> {
        self.enter_nested()?;
        let result = self.validate_array_inner();
        self.nesting_depth -= 1;
        result
    }

    fn validate_array_inner(&mut self) -> Result<(), ValidationError> {
        self.advance(); // consume '['
        self.skip_whitespace();

        // Empty array
        if self.peek() == Some(b']') {
            self.advance();
            return Ok(());
        }

        loop {
            self.validate_value()?;
            self.skip_whitespace();

            match self.peek() {
                Some(b',') => {
                    self.advance();
                    self.skip_whitespace();
                    // Check for trailing comma
                    if self.peek() == Some(b']') {
                        return Err(self.error(ValidationErrorKind::UnexpectedCharacter {
                            expected: "JSON value",
                            found: ']',
                        }));
                    }
                }
                Some(b']') => {
                    self.advance();
                    return Ok(());
                }
                Some(_) => {
                    return Err(self.error(ValidationErrorKind::UnexpectedCharacter {
                        expected: "',' or ']'",
                        found: crate::text::utf8::decode_char_at(self.input, self.offset),
                    }));
                }
                None => {
                    return Err(self.error(ValidationErrorKind::UnexpectedEof {
                        expected: "',' or ']'",
                    }));
                }
            }
        }
    }

    /// Validate a JSON string.
    fn validate_string(&mut self) -> Result<(), ValidationError> {
        self.advance(); // consume opening quote

        loop {
            match self.peek() {
                Some(b'"') => {
                    self.advance();
                    return Ok(());
                }
                Some(b'\\') => {
                    self.validate_escape()?;
                }
                Some(b) if b < 0x20 => {
                    return Err(self.error(ValidationErrorKind::ControlCharacter { byte: b }));
                }
                Some(_) => {
                    // Validate UTF-8 sequence
                    self.validate_utf8_char()?;
                }
                None => {
                    return Err(self.error(ValidationErrorKind::UnclosedString));
                }
            }
        }
    }

    /// Validate a single UTF-8 character (may be multi-byte).
    fn validate_utf8_char(&mut self) -> Result<(), ValidationError> {
        let b = self.peek().unwrap();

        // Single byte ASCII (0x00-0x7F)
        if b < 0x80 {
            self.advance();
            return Ok(());
        }

        // Determine expected length and validate leading byte
        let (len, min_cp, max_cp) = if b & 0xE0 == 0xC0 {
            (2, 0x80u32, 0x7FFu32)
        } else if b & 0xF0 == 0xE0 {
            (3, 0x800u32, 0xFFFFu32)
        } else if b & 0xF8 == 0xF0 {
            (4, 0x10000u32, 0x10FFFFu32)
        } else {
            return Err(self.error(ValidationErrorKind::InvalidUtf8));
        };

        // Check we have enough bytes
        if self.offset + len > self.input.len() {
            return Err(self.error(ValidationErrorKind::InvalidUtf8));
        }

        // Validate continuation bytes
        for i in 1..len {
            let cont = self.input[self.offset + i];
            if cont & 0xC0 != 0x80 {
                return Err(self.error(ValidationErrorKind::InvalidUtf8));
            }
        }

        // Decode and validate codepoint
        let cp = match len {
            2 => ((b as u32 & 0x1F) << 6) | (self.input[self.offset + 1] as u32 & 0x3F),
            3 => {
                ((b as u32 & 0x0F) << 12)
                    | ((self.input[self.offset + 1] as u32 & 0x3F) << 6)
                    | (self.input[self.offset + 2] as u32 & 0x3F)
            }
            4 => {
                ((b as u32 & 0x07) << 18)
                    | ((self.input[self.offset + 1] as u32 & 0x3F) << 12)
                    | ((self.input[self.offset + 2] as u32 & 0x3F) << 6)
                    | (self.input[self.offset + 3] as u32 & 0x3F)
            }
            _ => unreachable!(),
        };

        // Check for overlong encoding
        if cp < min_cp || cp > max_cp {
            return Err(self.error(ValidationErrorKind::InvalidUtf8));
        }

        // Check for surrogate codepoints (invalid in UTF-8)
        if (0xD800..=0xDFFF).contains(&cp) {
            return Err(self.error(ValidationErrorKind::InvalidUtf8));
        }

        // Advance past all bytes
        for _ in 0..len {
            self.advance();
        }

        Ok(())
    }

    /// Validate an escape sequence.
    fn validate_escape(&mut self) -> Result<(), ValidationError> {
        self.advance(); // consume backslash

        match self.peek() {
            Some(b'"' | b'\\' | b'/' | b'b' | b'f' | b'n' | b'r' | b't') => {
                self.advance();
                Ok(())
            }
            Some(b'u') => {
                self.advance();
                let high = self.validate_unicode_escape()?;

                // Check for surrogate pair
                if (0xD800..=0xDBFF).contains(&high) {
                    // High surrogate - must be followed by \uXXXX low surrogate
                    if self.peek() != Some(b'\\') {
                        return Err(
                            self.error(ValidationErrorKind::UnpairedSurrogate { codepoint: high })
                        );
                    }
                    self.advance();
                    if self.peek() != Some(b'u') {
                        return Err(
                            self.error(ValidationErrorKind::UnpairedSurrogate { codepoint: high })
                        );
                    }
                    self.advance();

                    let low = self.validate_unicode_escape()?;
                    if !(0xDC00..=0xDFFF).contains(&low) {
                        return Err(
                            self.error(ValidationErrorKind::UnpairedSurrogate { codepoint: high })
                        );
                    }
                } else if (0xDC00..=0xDFFF).contains(&high) && !self.jq_lenient {
                    // Lone *low* surrogate. jq accepts it and substitutes
                    // U+FFFD (#2012, the same leniency #2008 gave this
                    // crate's own decoder), so lenient mode lets it through.
                    // A lone *high* surrogate is rejected by both and is
                    // handled by the arm above, which lenient mode leaves
                    // alone.
                    return Err(
                        self.error(ValidationErrorKind::UnpairedSurrogate { codepoint: high })
                    );
                }

                Ok(())
            }
            Some(_) => Err(self.error(ValidationErrorKind::InvalidEscape {
                sequence: crate::text::utf8::decode_char_at(self.input, self.offset),
            })),
            None => Err(self.error(ValidationErrorKind::UnclosedString)),
        }
    }

    /// Validate a \uXXXX unicode escape and return the codepoint.
    fn validate_unicode_escape(&mut self) -> Result<u16, ValidationError> {
        let mut value: u16 = 0;

        for _ in 0..4 {
            match self.peek() {
                Some(b @ b'0'..=b'9') => {
                    value = value * 16 + (b - b'0') as u16;
                    self.advance();
                }
                Some(b @ b'a'..=b'f') => {
                    value = value * 16 + (b - b'a' + 10) as u16;
                    self.advance();
                }
                Some(b @ b'A'..=b'F') => {
                    value = value * 16 + (b - b'A' + 10) as u16;
                    self.advance();
                }
                Some(_) => {
                    return Err(self.error(ValidationErrorKind::InvalidUnicodeEscape {
                        reason: "expected 4 hex digits",
                    }));
                }
                None => {
                    return Err(self.error(ValidationErrorKind::InvalidUnicodeEscape {
                        reason: "unexpected end of input",
                    }));
                }
            }
        }

        Ok(value)
    }

    /// Consume a run of ASCII digits, returning how many were consumed.
    ///
    /// Replaces `while matches!(self.peek(), Some(b'0'..=b'9')) { self.advance(); }`,
    /// which paid a bounds check and an `Option` construction per digit. Digits
    /// can contain no line terminator, so bumping `column` by the run length is
    /// exactly equivalent to that many `advance()` calls.
    #[inline]
    fn skip_digits(&mut self) -> usize {
        let rest = &self.input[self.offset..];
        let n = rest
            .iter()
            .position(|b| !b.is_ascii_digit())
            .unwrap_or(rest.len());
        self.offset += n;
        self.column += n;
        n
    }

    /// Length of the decNumber special value (`nan`, `NaN5`, `sNaN`, `inf`,
    /// `Infinity`, optionally signed -- [`jq_special_number`], #2877) at the
    /// current offset, or `None` if the token there is not one. The token
    /// is the maximal run of bytes a JSON scalar can be made of (ASCII
    /// alphanumerics, `.`, `-`, `+`), and the whole run has to validate, so
    /// `nan1.5`, `nanx` and `infinity1` all fall through to the ordinary
    /// dispatch and its errors, as jq rejects them.
    ///
    /// Cheap to ask on every value: it looks past the first byte only when
    /// that byte can start such a word, and past a sign only when a letter
    /// follows it, so an ordinary number or keyword costs one comparison.
    fn special_number_len(&self) -> Option<usize> {
        let rest = &self.input[self.offset..];
        match rest.first()? {
            b'n' | b'N' | b'i' | b'I' | b's' | b'S' => {}
            b'+' | b'-' if rest.get(1).is_some_and(u8::is_ascii_alphabetic) => {}
            _ => return None,
        }
        let len = rest
            .iter()
            .position(|&b| !(b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'+')))
            .unwrap_or(rest.len());
        jq_special_number(&rest[..len]).map(|_| len)
    }

    /// Validate a JSON number.
    fn validate_number(&mut self) -> Result<(), ValidationError> {
        // Optional sign. `+` reaches here only from lenient mode's own
        // dispatch arm (#2877) -- strict mode rejects it as `LeadingPlus`
        // before ever calling this -- and is peeled exactly like `-`, so
        // the grammar below is the same for `+X` and `X`.
        let sign = self.peek().filter(|b| matches!(b, b'-' | b'+'));
        if sign.is_some() {
            self.advance();
        }

        // Integer part
        let integer_digits = match self.peek() {
            Some(b'0') => {
                self.advance();
                // A redundant leading zero (`01`, `007`) is RFC 8259's own
                // rejection; jq accepts it (#1094), so lenient mode reads
                // the run and moves on.
                if matches!(self.peek(), Some(b'0'..=b'9')) {
                    if !self.jq_lenient {
                        return Err(self.error(ValidationErrorKind::LeadingZero));
                    }
                    self.skip_digits();
                }
                1
            }
            Some(b'1'..=b'9') => {
                self.advance();
                1 + self.skip_digits()
            }
            // jq accepts a missing integer part before the decimal point
            // (`.5`, `-.5`, #2240). The fraction below then has to supply
            // at least one digit, which is what keeps a bare `.`, `-.` and
            // `.e5` rejected here exactly as jq rejects them.
            Some(b'.') if self.jq_lenient => 0,
            Some(_) | None => {
                return Err(self.error(ValidationErrorKind::InvalidNumber {
                    reason: if sign == Some(b'+') {
                        "expected digit after plus sign"
                    } else {
                        "expected digit after minus sign"
                    },
                }));
            }
        };

        // Optional fractional part
        if self.peek() == Some(b'.') {
            self.advance();

            // Must have at least one digit after the decimal point --
            // except in lenient mode, where a fraction elided before an
            // exponent (`1.e5`, #2240) is a spelling jq accepts.
            //
            // A *bare* trailing dot (`5.`, `007.`, `0.`) is jq's too, and
            // reads as the integer (`99999999999999999.` is
            // `99999999999999999`). It was refused here for #2240 (rule 4c)
            // because the materializers turned a large one into the wrong
            // integer; they drop the dot first now ([`strip_bare_trailing_dot`],
            // #6052), so this admits it. The dot still needs an integer part:
            // `.` and `-.` stay refused, as in jq.
            let fraction_digits = self.skip_digits();
            let elided = self.jq_lenient && integer_digits > 0;
            if fraction_digits == 0 && !elided {
                return Err(self.error(ValidationErrorKind::InvalidNumber {
                    reason: "expected digit after decimal point",
                }));
            }
        }

        // Optional exponent
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.advance();

            // Optional sign
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.advance();
            }

            // Must have at least one digit
            if self.skip_digits() == 0 {
                return Err(self.error(ValidationErrorKind::InvalidNumber {
                    reason: "expected digit in exponent",
                }));
            }
        }

        Ok(())
    }

    /// Validate a keyword (null, true, false).
    fn validate_keyword(&mut self) -> Result<(), ValidationError> {
        let start = self.offset;

        // Collect alphabetic characters
        while matches!(self.peek(), Some(b'a'..=b'z')) {
            self.advance();
        }

        let keyword = &self.input[start..self.offset];

        match keyword {
            b"null" | b"true" | b"false" => Ok(()),
            _ => {
                let found = String::from_utf8_lossy(keyword).into_owned();
                // Reset position to start for error reporting
                let err_pos = Position {
                    offset: start,
                    line: self.line,
                    column: self.column - (self.offset - start),
                };
                Err(ValidationError {
                    kind: ValidationErrorKind::InvalidKeyword { found },
                    position: err_pos,
                })
            }
        }
    }

    /// Skip whitespace characters (space, tab, newline, carriage return).
    fn skip_whitespace(&mut self) {
        while let Some(b) = self.peek() {
            match b {
                b' ' | b'\t' => {
                    self.offset += 1;
                    self.column += 1;
                }
                b'\n' => {
                    self.offset += 1;
                    self.line += 1;
                    self.column = 1;
                }
                b'\r' => {
                    self.offset += 1;
                    // Handle CRLF
                    if self.peek() == Some(b'\n') {
                        self.offset += 1;
                    }
                    self.line += 1;
                    self.column = 1;
                }
                _ => break,
            }
        }
    }

    /// Peek at the current byte without advancing.
    #[inline]
    fn peek(&self) -> Option<u8> {
        self.input.get(self.offset).copied()
    }

    /// Advance to the next byte.
    #[inline]
    fn advance(&mut self) -> Option<u8> {
        if self.offset >= self.input.len() {
            return None;
        }
        let b = self.input[self.offset];
        self.offset += 1;
        self.column += 1;
        Some(b)
    }

    /// Check if we're at end of input.
    #[inline]
    fn is_eof(&self) -> bool {
        self.offset >= self.input.len()
    }

    /// Get current position.
    fn position(&self) -> Position {
        Position {
            offset: self.offset,
            line: self.line,
            column: self.column,
        }
    }

    /// Create an error at current position.
    fn error(&self, kind: ValidationErrorKind) -> ValidationError {
        ValidationError {
            kind,
            position: self.position(),
        }
    }
}

/// Validate JSON input.
///
/// Convenience function that creates a validator and runs it.
///
/// # Example
///
/// ```
/// use succinctly::json::validate::validate;
///
/// assert!(validate(br#"{"key": "value"}"#).is_ok());
/// assert!(validate(br#"{"key": }"#).is_err());
/// ```
pub fn validate(input: &[u8]) -> Result<(), ValidationError> {
    Validator::new(input).validate()
}

/// [`validate`], with the accept-set real jq applies to a JSON *value*
/// argument (`--argjson`/`--jsonargs`, and a `--seq` record) rather than
/// RFC 8259's (#2052).
///
/// Six spellings jq accepts and RFC 8259 does not, each captured live from
/// jq 1.7.1 via `jq -nc --argjson x <value> '$x'`:
///
/// | spelling | jq 1.7.1 | rule |
/// |---|---|---|
/// | `007`, `00`, `00.5` | `7`, `0`, `0.5` | redundant leading zero (#1094) |
/// | `.5`, `-.5`, `.05` | `0.5`, `-0.5`, `0.05` | elided integer part (#2240) |
/// | `1.e5`, `1.E5` | `1E+5` | fraction elided before an exponent (#2240) |
/// | `"\udc00"` (escaped) | U+FFFD | lone *low* surrogate escape (#2012) |
/// | `+1`, `+.5`, `+1.500`, `+007.e5` | `1`, `0.5`, `1.500`, `7E+5` | leading `+`, composing with all of the above (#2877, [`strip_leading_plus`]) |
/// | `nan`, `NaN0`, `sNaN`, `-nan`, `inf`, `Infinity`, `-Infinity`, `+inf` | `null`, `null`, `null`, `null`, `1.7976931348623157e+308`, ... | decNumber's special values, as real NaN/infinity numbers (#2877, [`jq_special_number`]) |
///
/// Nothing else moves. A lone *high* surrogate, a control character in a
/// string, trailing content, `0x10`, `1_000`, `1.2.3`, a doubled sign
/// (`+-1`), a word that is not one of decNumber's (`nanx`, `inf1`,
/// `infinity1`) and a NaN with anything but zeros after it (`nan1`, `nan1.5`,
/// `nan(1)`) stay rejected, as they are in jq.
///
/// A bare trailing dot (`5.`, `007.`, `0.`) is accepted and read as the integer, as jq does
/// (#6052). It was refused from #2240 until then, because the materializers turned a large
/// one into the wrong integer; [`strip_bare_trailing_dot`] is what they apply now.
///
/// This mode exists because the alternative -- rewriting the input text
/// once per leniency to get it past a stricter validator -- does not scale.
/// That was `jq_runner`'s shape until #2052: three hand-written normalizers
/// composed in an order-sensitive chain, each independently reimplementing
/// the mismatch between `serde_json`'s grammar and this crate's own
/// decoder, and a fourth needed for every leniency after. #2012 had already
/// shipped and then fixed a composition bug in it (two normalizers applied
/// independently against the untouched original rejected a value needing
/// both). Stating the accept-set once, in the validator that already walks
/// the grammar, replaces all of it -- and drops `serde_json`'s own
/// magnitude rejection with it, which was a jq divergence rather than a
/// safeguard (`--argjson x 1e400` is `1E+400` in jq 1.7.1).
///
/// **The accept-set must equal what the decoder materializes.** A spelling
/// admitted here that `json_bytes_to_owned_value_checked` then refuses is a
/// #1247-shaped "validated, then failed to decode" error;
/// `jq_lenient_accept_set_matches_the_decoder_2052` in this module's tests
/// runs both sides over every spelling above to hold the two together.
///
/// # Example
///
/// ```
/// use succinctly::json::validate::{validate, validate_jq_lenient};
///
/// assert!(validate(b"007").is_err());
/// assert!(validate_jq_lenient(b"007").is_ok());
/// assert!(validate_jq_lenient(b"5.").is_ok());
/// assert!(validate(b"5.").is_err());
/// assert!(validate_jq_lenient(b".").is_err());
/// ```
pub fn validate_jq_lenient(input: &[u8]) -> Result<(), ValidationError> {
    Validator::new(input).jq_lenient().validate()
}

/// Length (0 or 1) of an optional leading `-` sign at the start of `bytes`.
///
/// Shared building block for every "does this number-shaped span start with
/// an optional sign, and what comes right after it" check in this file
/// ([`is_valid_number`], [`strip_redundant_leading_zeros`],
/// [`has_leading_dot`], `parse_computed_float_token`) -- previously each
/// hand-rolled its own sign-stripping in a different style (index bump,
/// slice split via `match` on `first()`, `strip_prefix`), a fourth
/// independent copy of the same one-byte check.
#[must_use]
fn sign_len(bytes: &[u8]) -> usize {
    usize::from(bytes.first() == Some(&b'-'))
}

/// True if `bytes` is *exactly* one RFC 8259 JSON number token, with
/// nothing before or after it.
///
/// Grammar: optional `-`, `0`|`[1-9][0-9]*` integer part, optional
/// `.`-fraction requiring ≥1 digit, optional exponent requiring ≥1 digit.
/// This is the same grammar `Validator::validate_number` enforces as one
/// step of a larger document walk (with position tracking and detailed
/// error variants for diagnostics); this free function instead answers a
/// narrower, allocation-free question for a caller that already has a
/// candidate token isolated and just needs a yes/no on the whole slice —
/// e.g. a semi-index number token whose byte span was scanned leniently and
/// may not actually be valid JSON number syntax (see #966), or a YAML
/// scalar already routed to numeric dispatch that needs to know whether
/// it's safe to echo as a JSON number literal verbatim (see #957, #918).
///
/// # Example
///
/// ```
/// use succinctly::json::validate::is_valid_number;
///
/// assert!(is_valid_number(b"-3.14e10"));
/// assert!(!is_valid_number(b"007"));      // leading zero
/// assert!(!is_valid_number(b"1.2.3"));    // two decimal points
/// assert!(!is_valid_number(b"1."));       // no digit after '.'
/// ```
#[must_use]
pub fn is_valid_number(bytes: &[u8]) -> bool {
    let mut i = sign_len(bytes);
    match bytes.get(i) {
        Some(b'0') => i += 1,
        Some(b'1'..=b'9') => {
            i += 1;
            while matches!(bytes.get(i), Some(b'0'..=b'9')) {
                i += 1;
            }
        }
        _ => return false,
    }
    if bytes.get(i) == Some(&b'.') {
        i += 1;
        let start = i;
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    if matches!(bytes.get(i), Some(b'e' | b'E')) {
        i += 1;
        if matches!(bytes.get(i), Some(b'+' | b'-')) {
            i += 1;
        }
        let start = i;
        while matches!(bytes.get(i), Some(b'0'..=b'9')) {
            i += 1;
        }
        if i == start {
            return false;
        }
    }
    i == bytes.len()
}

/// [`is_valid_number`]'s answer as the token's text (#7287).
///
/// `Some` exactly when the bytes are an RFC 8259 number, borrowed as a `&str` without a second
/// validation pass. The grammar admits
/// only ASCII bytes (`-`, `+`, `.`, `e`, `E` and digits), and ASCII is UTF-8, so a number that
/// passed has nothing left for `str::from_utf8` to check.
#[must_use]
#[allow(unsafe_code)] // skips a UTF-8 pass over bytes the number grammar just proved ASCII (#7287)
pub fn valid_number_str(bytes: &[u8]) -> Option<&str> {
    if !is_valid_number(bytes) {
        return None;
    }
    debug_assert!(bytes.is_ascii());
    // SAFETY: `is_valid_number` accepted `bytes`, and every byte its grammar admits is ASCII
    // (`-`, `+`, `.`, `e`, `E`, `0`-`9`), so `bytes` is valid UTF-8.
    Some(unsafe { core::str::from_utf8_unchecked(bytes) })
}

/// Strip a redundant leading zero (`007` -> `7`, `-007` -> `-7`) from a
/// single, already-isolated number token's integer part.
///
/// Real jq's own number reader tolerates a leading zero that strict
/// RFC 8259 doesn't; this is the shared building block two independent
/// "recover a lenient-but-invalid number's own literal spelling"
/// call sites use (`OwnedValue::from_number_bytes` in `src/jq/value.rs`,
/// and [`crate::json::light`]'s `DocumentValue::number_literal`
/// implementation, #1149) -- strip the redundant zero(s), re-check
/// [`is_valid_number`] on the result, and materialize *that* stripped
/// text as the literal spelling if it passes (real jq's own display
/// drops the redundant zero but otherwise preserves the spelling
/// unchanged, e.g. `007e5` -> `7E+5`, `007.500` -> `7.500`).
///
/// Returns `None` when there's nothing to strip -- either the integer
/// part doesn't start with a redundant `0` at all (an ordinary number,
/// the overwhelmingly common case, kept allocation-free), or it's a bare
/// `0`/`0.x`-style integer part RFC 8259 already accepts unchanged. An
/// all-zero run (`00`, `-000`) strips down to a single `0`, not empty.
///
/// Deliberately scoped to one token. It was written as the narrow
/// counterpart of `normalize_leading_zero_numbers`
/// (`src/bin/succinctly/jq_runner.rs`, #1094), which scanned a whole raw
/// JSON *string* while tracking string-literal context to find every number
/// token inside it; #2052 removed that normalizer in favour of
/// [`validate_jq_lenient`], and both of this function's own callers already
/// receive one isolated span, so neither ever needed that machinery.
#[must_use]
pub fn strip_redundant_leading_zeros(bytes: &[u8]) -> Option<Vec<u8>> {
    let (sign, rest) = bytes.split_at(sign_len(bytes));
    if rest.first() != Some(&b'0') || !rest.get(1).is_some_and(u8::is_ascii_digit) {
        return None;
    }
    let mut i = 0;
    while rest.get(i) == Some(&b'0') && rest.get(i + 1).is_some_and(u8::is_ascii_digit) {
        i += 1;
    }
    let mut stripped = Vec::with_capacity(bytes.len() - i);
    stripped.extend_from_slice(sign);
    stripped.extend_from_slice(&rest[i..]);
    Some(stripped)
}

/// `bytes` without its final `.` when it is an optionally signed run of digits and nothing but
/// a bare trailing dot (`5.` -> `5`, `-007.` -> `-007`, `+5.` -> `+5`); `None` for anything
/// else, `1.5.` and `.` included.
///
/// jq reads such a token as the integer and prints it as one (`99999999999999999.` is
/// `99999999999999999`, #6052). The three funnels that turn a token into a number
/// ([`OwnedValue::from_number_bytes`](crate::jq::OwnedValue::from_number_bytes), the
/// document reader's `number_literal` and `tonumber`) apply this first, so the literal they
/// keep is the digits and every other leniency (a `+`, a redundant leading zero) composes with
/// it. Before #6052 the dot was left to the lossy `f64` fallback, which turned a large integer
/// into the wrong one. jq mode only: yq reads the token as a float.
///
/// # Example
///
/// ```
/// use succinctly::json::validate::strip_bare_trailing_dot;
///
/// assert_eq!(strip_bare_trailing_dot(b"99999999999999999."), Some(&b"99999999999999999"[..]));
/// assert_eq!(strip_bare_trailing_dot(b"-007."), Some(&b"-007"[..]));
/// assert_eq!(strip_bare_trailing_dot(b"1.5."), None);
/// assert_eq!(strip_bare_trailing_dot(b"1.e5"), None);
/// assert_eq!(strip_bare_trailing_dot(b"."), None);
/// ```
#[must_use]
pub fn strip_bare_trailing_dot(bytes: &[u8]) -> Option<&[u8]> {
    let body = bytes.strip_suffix(b".")?;
    let digits = body
        .strip_prefix(b"-")
        .or_else(|| body.strip_prefix(b"+"))
        .unwrap_or(body);
    (!digits.is_empty() && digits.iter().all(u8::is_ascii_digit)).then_some(body)
}

/// Whether `bytes` becomes valid RFC 8259 number syntax after inserting a
/// single `0` immediately after a trailing `.` that sits right before an
/// exponent marker (`1.e999` -> `1.0e999`).
///
/// Real jq's own number reader tolerates this shape, the same kind of
/// leniency [`strip_redundant_leading_zeros`] already models for a
/// redundant leading zero. Shared for the identical reason that function
/// is: two independent "recover a lenient-but-invalid number's own
/// literal spelling" call sites need it
/// ([`OwnedValue::from_number_bytes`](crate::jq::OwnedValue::from_number_bytes)
/// and [`crate::json::light`]'s `DocumentValue::number_literal`
/// implementation, #2220).
///
/// Composes with the leading-zero leniency too: pass a
/// [`strip_redundant_leading_zeros`] result here (when one exists) instead
/// of the original `bytes`, so a token with *both* issues at once
/// (`007.e999`) is still recognized -- inserting the trailing-dot fixup
/// never touches the leading digits either way, so checking on whichever
/// form already applies is sufficient; there is no need to try every
/// combination of "stripped or not."
///
/// Returns `bool`, not the fixed-up candidate `Option<Vec<u8>>` the way
/// [`strip_redundant_leading_zeros`] does: both call sites always
/// materialize the *original* `bytes` on success, never this function's
/// own inserted-`0` candidate, so there is no stripped text either caller
/// ever wants back.
#[must_use]
pub fn has_trailing_dot_before_exponent(bytes: &[u8]) -> bool {
    let Some(dot_pos) = bytes
        .windows(2)
        .position(|w| w[0] == b'.' && (w[1] == b'e' || w[1] == b'E'))
    else {
        return false;
    };
    let mut fixed = Vec::with_capacity(bytes.len() + 1);
    fixed.extend_from_slice(&bytes[..=dot_pos]);
    fixed.push(b'0');
    fixed.extend_from_slice(&bytes[dot_pos + 1..]);
    is_valid_number(&fixed)
}

/// Whether `bytes` becomes valid RFC 8259 number syntax after inserting a
/// single `0` right after an optional leading `-` and before a leading `.`
/// (`.5` -> `0.5`, `-.5` -> `-0.5`).
///
/// Real jq's own number reader accepts a leading `.` (with or without a
/// preceding `-`) when at least one digit follows -- not valid per strict
/// RFC 8259, but a real jq-accepted spelling this crate's own document-input
/// scanners recognize as a number span (`number_literal_end`, #1171).
/// Shared for the identical reason [`has_trailing_dot_before_exponent`]
/// above is: two independent "recover a lenient-but-invalid number's own
/// literal spelling" call sites need it
/// ([`OwnedValue::from_number_bytes`](crate::jq::OwnedValue::from_number_bytes)
/// and [`crate::json::light`]'s `DocumentValue::number_literal`
/// implementation) -- previously duplicated inline at the first of those
/// two, and missing entirely from the second, which is what let a
/// leading-dot literal reached through the generic evaluator's own
/// materialization (not just the primary document-input path
/// `from_number_bytes` backs) silently lose precision instead of
/// preserving its source spelling (#2240 code review: `--argjson x
/// '.9999999999999999999999'` returned `1`, not jq's own
/// `0.9999999999999999999999`, once #2240's own fix let `--argjson`
/// accept a leading-dot literal in the first place rather than rejecting
/// it outright).
///
/// Returns `bool`, not the fixed-up candidate, for the identical reason
/// [`has_trailing_dot_before_exponent`] does: both callers always
/// materialize the *original* `bytes` on success, never this function's
/// own inserted-`0` candidate.
#[must_use]
pub fn has_leading_dot(bytes: &[u8]) -> bool {
    let prefix_len = sign_len(bytes);
    if bytes.get(prefix_len) != Some(&b'.') {
        return false;
    }
    let mut fixed = Vec::with_capacity(bytes.len() + 1);
    fixed.extend_from_slice(&bytes[..prefix_len]);
    fixed.push(b'0');
    fixed.extend_from_slice(&bytes[prefix_len..]);
    is_valid_number(&fixed)
}

/// decNumber's special values, as jq reads them (#2877, #7522).
///
/// The grammar is an optional `+`/`-`, then a case-insensitive `inf` |
/// `infinity` | `nan[0]*` | `snan[0]*`; the whole slice must match. A NaN
/// whose payload digits are not all zero is not a number: jq 1.8 rejects it
/// (CVE-2024-53427, "Reject NaN with payload while parsing JSON": `NaN1`,
/// `nan123`, `-sNaN10`, `NaN01`), where jq 1.7.1 reads every `nan[0-9]*`
/// (`docs/compliance/jq/limitations.md` records the divergence from the
/// pinned 1.7.1). `NaN0`, `NaN000` and `sNaN0` stay numbers in 1.8.2: its
/// check is "the payload is not zero", not "there are payload digits".
/// Returns the value -- NaN for either NaN spelling (the sign and the payload
/// digits are not observable through jq's printer, which renders every NaN
/// as `null`), `f64::INFINITY` or `f64::NEG_INFINITY` for the infinities.
///
/// jq 1.7.1 builds with decNumber: `check_literal` (`src/jv_parse.c`) sends
/// any token that is not `t…`/`f…`/`nu…` to `jv_number_with_literal`, which
/// calls `decNumberFromString`, so the grammar of a number *word* is
/// decNumber's -- a NaN takes an optional digit payload and a signalling
/// NaN is accepted too. Captured live from `/usr/bin/jq` 1.7.1, nested and
/// top-level alike: `nan`, `NaN`, `-nan`, `+nan`, `nan1`, `nan0012`,
/// `sNaN`, `SNAN12`, `inf`, `INF`, `Infinity`, `iNfInItY`, `+inf`,
/// `-Infinity` are all numbers; `nana`, `nanx`, `nan.`, `nan1.5`, `nan1e3`,
/// `nan-1`, `nan(1)`, `qnan`, `ssnan`, `nA`, `infin`, `Infinite`,
/// `infinity1`, `inf1`, `sinf`, `infx` and `1nan` are all `Invalid numeric
/// literal`. Rust's own `f64: FromStr` covers most of the accepting rows
/// but rejects `sNaN` and `nan12`, which is why this exists rather than a
/// bare `parse::<f64>()`.
///
/// The one definition of that grammar (CLAUDE.md's #106 rule): the `--seq`
/// reader's `number_is_valid` (`src/bin/succinctly/jq_seq_reader.rs`, #1723)
/// implemented it first and now calls this; the document dispatchers in
/// [`crate::json::light`], [`OwnedValue::from_number_bytes`](crate::jq::OwnedValue::from_number_bytes),
/// the lenient [`Validator`] and jq-mode `tonumber` all ask the same
/// question here.
///
/// # Example
///
/// ```
/// use succinctly::json::validate::jq_special_number;
///
/// assert!(jq_special_number(b"NaN").is_some_and(f64::is_nan));
/// assert!(jq_special_number(b"sNaN0").is_some_and(f64::is_nan));
/// assert_eq!(jq_special_number(b"sNaN12"), None);
/// assert_eq!(jq_special_number(b"-Infinity"), Some(f64::NEG_INFINITY));
/// assert_eq!(jq_special_number(b"+inf"), Some(f64::INFINITY));
/// assert_eq!(jq_special_number(b"nanx"), None);
/// assert_eq!(jq_special_number(b"inf1"), None);
/// assert_eq!(jq_special_number(b"1"), None);
/// ```
#[must_use]
pub fn jq_special_number(bytes: &[u8]) -> Option<f64> {
    let (negative, body) = match bytes.first() {
        Some(b'-') => (true, &bytes[1..]),
        Some(b'+') => (false, &bytes[1..]),
        _ => (false, bytes),
    };
    if body.eq_ignore_ascii_case(b"inf") || body.eq_ignore_ascii_case(b"infinity") {
        return Some(if negative {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        });
    }
    let nan_body = match body.first() {
        Some(b's' | b'S') => &body[1..],
        _ => body,
    };
    let payload = nan_body.get(..3)?;
    if !payload.eq_ignore_ascii_case(b"nan") {
        return None;
    }
    // jq 1.8's `jv_number_with_literal`: a NaN with a non-zero payload is an invalid literal.
    nan_body[3..].iter().all(|&b| b == b'0').then_some(f64::NAN)
}

/// Whether `text` could hold a [`jq_special_number`] NaN anywhere.
///
/// Every NaN spelling contains `nan`, in any case, so a byte scan lets a
/// caller skip walking a value parsed from `text` for NaNs when there can be
/// none (#3309). `true` for text that merely mentions it (`"banana"`).
///
/// # Example
///
/// ```
/// use succinctly::json::validate::may_spell_nan;
///
/// assert!(may_spell_nan(b"[1,-sNaN12]"));
/// assert!(may_spell_nan(br#"{"k":"banana"}"#));
/// assert!(!may_spell_nan(br#"{"n":null,"x":[1e3,-Infinity]}"#));
/// ```
#[must_use]
pub fn may_spell_nan(text: &[u8]) -> bool {
    text.windows(3).any(|w| w.eq_ignore_ascii_case(b"nan"))
}

/// `bytes` without its leading `+`, when a digit or `.` follows it (#2877).
///
/// `None` otherwise -- including for a bare `+`, a doubled sign (`+-1`,
/// `++1`) and a `+` before a word (`+nan` is [`jq_special_number`]'s to
/// read, sign included).
///
/// jq 1.7.1 accepts a leading `+` on every decimal spelling it accepts
/// without one, and prints the same text either way: `+1` -> `1`, `+01` ->
/// `1`, `+.5` -> `0.5`, `+1.500` -> `1.500`, `+1e400` -> `1E+400`,
/// `+007.e5` -> `7E+5` (captured live). So the rule every caller applies is
/// "`+X` behaves exactly like `X`": peel the sign here, then run the
/// unsigned text through whatever the caller already does for `X` -- the
/// strict grammar, the leading-dot/leading-zero/trailing-dot escapes, a
/// bare trailing dot (dropped first, #6052) -- so the two spellings cannot
/// drift apart. The literal a caller stores is the *unsigned* text, because
/// a `NumberLiteral`'s text is re-read as JSON by the reindex bridge and
/// storing `+…` would make that reparse depend on this leniency.
///
/// The digit-or-dot check is load-bearing, not defensive: `is_valid_number`
/// accepts a leading `-` of its own, so a doubled sign would otherwise peel
/// to a perfectly valid `-1` and succeed where jq errors (`Invalid numeric
/// literal`, both `+-1` and `++1`).
///
/// # Example
///
/// ```
/// use succinctly::json::validate::strip_leading_plus;
///
/// assert_eq!(strip_leading_plus(b"+1.500"), Some(&b"1.500"[..]));
/// assert_eq!(strip_leading_plus(b"+.5"), Some(&b".5"[..]));
/// assert_eq!(strip_leading_plus(b"+-1"), None);
/// assert_eq!(strip_leading_plus(b"+"), None);
/// assert_eq!(strip_leading_plus(b"1"), None);
/// ```
#[must_use]
pub fn strip_leading_plus(bytes: &[u8]) -> Option<&[u8]> {
    let unsigned = bytes.strip_prefix(b"+")?;
    matches!(unsigned.first(), Some(b'0'..=b'9' | b'.')).then_some(unsigned)
}

/// Whether `bytes`, as written, is number text this crate preserves as a
/// literal spelling.
///
/// That is valid RFC 8259 number syntax, or one of the three jq leniencies
/// stored verbatim -- a leading `.` ([`has_leading_dot`], #1171), a
/// redundant leading zero ([`strip_redundant_leading_zeros`] then
/// [`is_valid_number`], #1149) or a fraction elided before an exponent
/// ([`has_trailing_dot_before_exponent`], #2220), the last two composing.
///
/// These are the same four gates, in the same order,
/// [`OwnedValue::from_number_bytes`](crate::jq::OwnedValue::from_number_bytes)
/// and [`crate::json::light`]'s `DocumentValue::number_literal` each apply
/// inline to a token; this names them once so the leading-`+` peel both
/// make (#2877, [`strip_leading_plus`]) can re-run exactly that set on the
/// unsigned text -- and nothing else, in particular none of the reindex
/// bridge's token checks that sit between those gates in
/// `from_number_bytes`.
///
/// # Example
///
/// ```
/// use succinctly::json::validate::is_preservable_number_literal;
///
/// assert!(is_preservable_number_literal(b"1.500"));
/// assert!(is_preservable_number_literal(b"007.e5"));
/// assert!(is_preservable_number_literal(b".5"));
/// assert!(!is_preservable_number_literal(b"1.2.3"));
/// assert!(!is_preservable_number_literal(b"nan"));
/// assert!(!is_preservable_number_literal(b"+1"));
/// ```
#[must_use]
pub fn is_preservable_number_literal(bytes: &[u8]) -> bool {
    if is_valid_number(bytes) || has_leading_dot(bytes) {
        return true;
    }
    let zero_stripped = strip_redundant_leading_zeros(bytes);
    if zero_stripped.as_deref().is_some_and(is_valid_number) {
        return true;
    }
    has_trailing_dot_before_exponent(zero_stripped.as_deref().unwrap_or(bytes))
}

/// Whether a nested number span, read as **user text**, is a number at all.
///
/// `false` exactly when
/// [`OwnedValue::from_number_bytes`](crate::jq::OwnedValue::from_number_bytes)
/// would fall through every gate to `Null`.
///
/// jq's parser rejects the whole document for such a span (`[1.2.3]`,
/// `[1ee5]`, `[9e999e999]`). The semi-index does not validate up front, so
/// the span reaches a reader instead, and a reader raises on it (#3222) --
/// the "validates what it decodes" rule ADR-0018's #2103 amendment settles
/// on. Until #3222 the funnels read it as `null` (#966).
///
/// The gates are the funnel's own, in its order: a preservable literal, a
/// decNumber special word (#2877), the leading-`+` peel, and the plain
/// `i64`/`f64` parse the lossy fallback makes (which admits a bare trailing
/// `.`, `1.`, as jq does). The reindex bridge's tokens are *not* decoded
/// here -- that needs provenance (`JsonNumber::bridge_value`, #3034).
/// `number_span_decodes_agrees_with_from_number_bytes_3222` pins the
/// equivalence with the funnel in both modes.
///
/// # Example
///
/// ```
/// use succinctly::json::validate::number_span_decodes;
///
/// assert!(number_span_decodes(b"1.500"));
/// assert!(number_span_decodes(b"007"));
/// assert!(number_span_decodes(b"1."));
/// assert!(number_span_decodes(b"+.5"));
/// assert!(number_span_decodes(b"-Infinity"));
/// assert!(!number_span_decodes(b"1.2.3"));
/// assert!(!number_span_decodes(b"1ee5"));
/// assert!(!number_span_decodes(b"9e999e999"));
/// ```
#[must_use]
pub fn number_span_decodes(bytes: &[u8]) -> bool {
    if is_preservable_number_literal(bytes) || jq_special_number(bytes).is_some() {
        return true;
    }
    if strip_leading_plus(bytes).is_some_and(is_preservable_number_literal) {
        return true;
    }
    core::str::from_utf8(bytes).is_ok_and(|s| s.parse::<i64>().is_ok() || s.parse::<f64>().is_ok())
}

/// The suffix [`computed_float_token`] appends to Rust's `{:e}` rendering,
/// giving the token its second exponent marker.
const COMPUTED_FLOAT_TOKEN_SUFFIX: &str = "e0";

/// The reindex bridge's spelling of a *computed* finite float (#2902) -- a
/// bare `OwnedValue::Float`, one with no source literal left -- built so the
/// reparse can tell it apart from every document literal and hand back a
/// bare `Float` again instead of a `NumberLiteral` carrying this text.
///
/// Rust's shortest-round-trip exponential rendering (`1e0`, `1.5e0`, `2e16`,
/// `5e-6`, `-0e0`) followed by a second `e0`: `1e0e0`, `2e16e0`. That
/// doubled exponent marker is the whole design, borrowed from
/// `NAN_SENTINEL`/`INFINITY_SENTINEL` (`src/jq/value.rs`, #472/#1083):
/// `str::parse::<f64>()`/`::<i64>()` both reject it, so no valid JSON
/// literal -- and none of the jq-lenient spellings this crate preserves as
/// literals either (a leading `.`, a redundant leading zero, a trailing `.`
/// before the exponent) -- can ever spell the same bytes; it starts with a
/// digit or `-digit`, so the semi-index scanner classifies it as a number;
/// and it is drawn from `[0-9.eE+-]`, so `nested_number_span`
/// (`src/json/light.rs`) captures it whole. A `+`-prefixed spelling of it
/// (`+1e0e0`) is a number token since #2877, but user text: the leading-`+`
/// peel in `from_number_bytes` re-runs only the lenient escapes, never this
/// decode, so it degrades to `null` like any malformed span.
///
/// This is *not* a display formatter: the value's spelling is re-derived
/// from the `f64` by whichever mode's computed-float rule applies once it
/// is back in an `OwnedValue` (`jq_bare_float_display`, `format_float_yq`,
/// `numeric_display_string`). Before #2902 the bridge spelled a computed
/// float with those display formatters directly, and the reparse -- which
/// cannot tell `1.0` written by the bridge from `1.0` written in a document
/// -- turned it into a literal, so `[0.5+0.5] | .[0] | tostring` echoed
/// `1.0` where real yq answers `1` and `[2*1e16] | .[0] | tostring` echoed
/// jq's literal-reformatting `2E+16` where real jq answers `2e+16`.
///
/// A malformed document span can spell the same shape (`[1e0e0]`, rejected
/// by every strict reader including jq's own). It is not a token there:
/// only a number read through an index built over bridge text decodes one
/// (`JsonNumber::bridge_value`), so `[1e0e0]` reads as `null` like `[1e0e1]`
/// (#3034).
///
/// `f` must be finite: NaN/±Infinity have their own sentinels, which every
/// caller emits first.
///
/// Checked with `assert!`, not `debug_assert!`, even though every current
/// caller already guarantees it (`to_json_at_depth`'s `Self::Float(f)` arm
/// re-checks `is_nan()`/`is_infinite()` before ever calling `float_fmt`):
/// `format!("{:e}", f64::NAN)` is `"NaN"` and the infinities are
/// `"inf"`/`"-inf"`, none digit-leading, so a future caller that skipped
/// the pre-filter would otherwise splice unparseable text into reindexed
/// JSON and corrupt the surrounding document silently in a release build,
/// rather than fail loudly the way an invariant violation should.
#[must_use]
pub(crate) fn computed_float_token(f: f64) -> String {
    assert!(
        f.is_finite(),
        "computed_float_token requires a finite value; NaN/Infinity use their own sentinels"
    );
    alloc::format!("{f:e}{COMPUTED_FLOAT_TOKEN_SUFFIX}")
}

/// Decodes a [`computed_float_token`], `None` for anything else -- the one
/// definition of the spelling, so the check cannot diverge between call
/// sites the way three copies of one predicate did in #106. Spelling only:
/// its readers (`JsonNumber::bridge_value`, `JsonNumber::bridge_computed_float`)
/// consult it only for a span read through an index built over bridge text
/// (#3034).
///
/// Strips the suffix, then requires the remainder to start the way `{:e}`
/// does (a digit or `-digit`), to still carry an exponent marker, and to
/// parse as a finite `f64`. The exponent requirement is what keeps a genuine
/// literal out: `1e0` ends in `e0` too, but its remainder `1` has no `e`,
/// while every `{:e}` rendering has exactly one.
#[must_use]
pub(crate) fn parse_computed_float_token(bytes: &[u8]) -> Option<f64> {
    let inner = bytes.strip_suffix(COMPUTED_FLOAT_TOKEN_SUFFIX.as_bytes())?;
    let digits = &inner[sign_len(inner)..];
    if !digits.first().is_some_and(u8::is_ascii_digit) || !inner.contains(&b'e') {
        return None;
    }
    let f: f64 = core::str::from_utf8(inner).ok()?.parse().ok()?;
    f.is_finite().then_some(f)
}

/// The suffix that marks a [`computed_int_token`]: `e0e1`, so the doubled exponent marker
/// that makes [`computed_float_token`] unparseable is here too, and the final `1` keeps the
/// two apart (a float token always ends in `e0`).
const COMPUTED_INT_TOKEN_SUFFIX: &str = "e0e1";

/// The reindex bridge's spelling of a *computed* integer (#6275) -- a bare
/// `OwnedValue::Int` in jq's number model, where it is a double and not a literal -- built so
/// the reparse hands back a bare `Int` instead of a `NumberLiteral` of the same digits (which
/// compares exactly against a decimal literal, where a computed number compares as a double).
///
/// The digits followed by [`COMPUTED_INT_TOKEN_SUFFIX`]: `2e0e1`, `-7e0e1`. Like
/// [`computed_float_token`], `str::parse::<f64>()` and `::<i64>()` both reject it, it starts
/// with a digit or `-digit`, and it is drawn from `[0-9e-]` so `nested_number_span` captures it
/// whole; only a number read through an index built over bridge text decodes one
/// (`JsonNumber::bridge_computed_int`, #3034).
#[cfg(test)]
#[must_use]
pub(crate) fn computed_int_token(n: i64) -> String {
    let mut token = String::new();
    write_computed_int_token(&mut token, n);
    token
}

/// [`computed_int_token`], appended to `out` without a `String` of its own: the bridge writes one
/// per computed integer of the value it serialises.
pub(crate) fn write_computed_int_token(out: &mut String, n: i64) {
    use core::fmt::Write;
    // Writing into a `String` is infallible.
    let _ = write!(out, "{n}{COMPUTED_INT_TOKEN_SUFFIX}");
}

/// Decodes a [`computed_int_token`], `None` for anything else -- the one definition of the
/// spelling, as [`parse_computed_float_token`] is for floats.
///
/// `i64::from_str` is the digit check: it takes exactly an optional sign and digits, so the only
/// thing left to refuse is the `+` it accepts.
#[must_use]
pub(crate) fn parse_computed_int_token(bytes: &[u8]) -> Option<i64> {
    let inner = bytes.strip_suffix(COMPUTED_INT_TOKEN_SUFFIX.as_bytes())?;
    if inner.first() == Some(&b'+') {
        return None;
    }
    core::str::from_utf8(inner).ok()?.parse().ok()
}

/// The reindex bridge's spelling of a *document* `.inf`/`-.INF`/`.NaN`
/// scalar (#1071): `7`, the spelling's position in
/// [`NONFINITE_LITERALS`](crate::yaml::NONFINITE_LITERALS), then
/// [`NONFINITE_LITERAL_TOKEN_SUFFIX`].
///
/// A document non-finite keeps the bytes it was written with (yq echoes
/// `.NaN` and `+.inf` as they came), where a computed one is a bare `Float`
/// spelled `NaN`/`+Inf`/`-Inf`, so the bridge has to carry *which* spelling,
/// not just that the value is non-finite. The text itself is not JSON number
/// syntax, so it cannot ride the bridge as written; this is the token for it.
/// The doubled exponent marker is [`computed_float_token`]'s trick again:
/// neither `str::parse::<f64>()` nor `::<i64>()` reads it, it starts with a
/// digit and is drawn from `[0-9e]` so the scanners capture it whole, and the
/// leading `7` keeps it apart from the NaN (`9e999e999`) and infinity
/// (`8e999e999`) tokens of a computed value. Only a number read through an
/// index built over bridge text decodes one (`JsonNumber::bridge_value`,
/// #3034).
pub(crate) const NONFINITE_LITERAL_TOKEN_SUFFIX: &str = "e999e999";

/// The [`NONFINITE_LITERAL_TOKEN_SUFFIX`] token for the spelling at `index`
/// in [`NONFINITE_LITERALS`](crate::yaml::NONFINITE_LITERALS).
#[must_use]
pub(crate) fn nonfinite_literal_token(index: usize) -> String {
    alloc::format!("7{index}{NONFINITE_LITERAL_TOKEN_SUFFIX}")
}

/// Decodes a [`nonfinite_literal_token`] to the spelling it stands for,
/// `None` for anything else -- the one definition of the shape, spelling
/// only like [`parse_computed_float_token`].
#[must_use]
pub(crate) fn parse_nonfinite_literal_token(bytes: &[u8]) -> Option<&'static str> {
    let index = bytes
        .strip_prefix(b"7")?
        .strip_suffix(NONFINITE_LITERAL_TOKEN_SUFFIX.as_bytes())?;
    // Digits only, no leading zero: exactly what `nonfinite_literal_token` writes.
    if index.is_empty() || index.len() > 2 || !index.iter().all(u8::is_ascii_digit) {
        return None;
    }
    if index.len() == 2 && index[0] == b'0' {
        return None;
    }
    let index: usize = core::str::from_utf8(index).ok()?.parse().ok()?;
    crate::yaml::NONFINITE_LITERALS.get(index).copied()
}

/// The YAML spellings of a null or a boolean other than `null`, `true` and `false` that cross the
/// reindex bridge (ADR-0028, #9106), each with what it resolves to. A token names one by its place
/// here, so the reader hands back the static text without allocating.
///
/// The boolean rows are read and written like the null ones, but nothing builds a spelled boolean
/// yet (#2802's P3).
const SCALAR_SPELLINGS: [(crate::jq::ScalarKind, &str); 8] = {
    use crate::jq::ScalarKind::{False, Null, True};
    [
        (Null, ""),
        (Null, "~"),
        (Null, "Null"),
        (Null, "NULL"),
        (True, "True"),
        (True, "TRUE"),
        (False, "False"),
        (False, "FALSE"),
    ]
};

/// The token of each [`SCALAR_SPELLINGS`] entry, written out so that a document full of spelled
/// nulls crosses without an allocation per null. The round-trip test ties the two tables together.
const SCALAR_SPELLING_TOKENS: [&str; 8] = [
    "30e999e999",
    "31e999e999",
    "32e999e999",
    "33e999e999",
    "34e999e999",
    "35e999e999",
    "36e999e999",
    "37e999e999",
];

/// The reindex bridge's token for a null or boolean spelled `text` (`~`, an empty value, `True`,
/// #9106): `3`, its place in [`SCALAR_SPELLINGS`], then [`NONFINITE_LITERAL_TOKEN_SUFFIX`]. `None`
/// for a text with no place there (a tag-forced `!!null x`), which crosses as its canonical value.
///
/// It follows [`nonfinite_literal_token`]: `str::parse` rejects it, the semi-index scanners read it
/// whole as a number span, and the leading `3` keeps it apart from every other family (`4`, `5` and
/// `6` spellings, `7` document non-finite, `8`/`9` computed non-finite). Only an index built over
/// bridge text decodes one (`JsonCursor::value`, #3034).
#[must_use]
pub(crate) fn scalar_spelling_token(
    kind: crate::jq::ScalarKind,
    text: &str,
) -> Option<&'static str> {
    let index = SCALAR_SPELLINGS
        .iter()
        .position(|&(of, spelling)| of == kind && spelling == text)?;
    Some(SCALAR_SPELLING_TOKENS[index])
}

/// Decodes a [`scalar_spelling_token`], `None` for anything else.
#[must_use]
pub(crate) fn parse_scalar_spelling_token(
    bytes: &[u8],
) -> Option<(crate::jq::ScalarKind, &'static str)> {
    let &[b'3', index @ b'0'..=b'7', ref suffix @ ..] = bytes else {
        return None;
    };
    (suffix == NONFINITE_LITERAL_TOKEN_SUFFIX.as_bytes())
        .then(|| SCALAR_SPELLINGS[usize::from(index - b'0')])
}

/// The suffix [`spelling_token`] ends in: [`NONFINITE_LITERAL_TOKEN_SUFFIX`]'s doubled exponent
/// marker, which `str::parse::<f64>()` and `::<i64>()` both reject. The same constant, not a copy:
/// the leading digit alone keeps the two families apart.
const SPELLING_TOKEN_SUFFIX: &str = NONFINITE_LITERAL_TOKEN_SUFFIX;

/// The reindex bridge's spelling of a YAML scalar whose source text is **not JSON number
/// syntax** (`0x1f`, `0o17`, `1_000`, `+5`, `.5`, `~`, `True`, #2802): `6`, the text's bytes as
/// three decimal digits each, then [`SPELLING_TOKEN_SUFFIX`].
///
/// Bridge text is read back into an `OwnedValue`, so writing the canonical form (`16` for
/// `0x1f`) loses the spelling yq echoes (`tostring`, `join`, `sort`, `to_entries |
/// from_entries`), and writing the text as is breaks the span (`0x1f` ends at the `x`, so it
/// crosses as `0`). This is the third token on the pattern of [`computed_float_token`] and
/// [`nonfinite_literal_token`]:
///
/// - the doubled exponent marker makes `str::parse` reject it, so no document literal can spell
///   the same bytes;
/// - it starts with a digit and is drawn from `[0-9e]`, so the semi-index scanners capture it
///   whole as a number span;
/// - the leading `6` keeps it apart from the computed NaN (`9e999e999`, `9e999e999e<bits>`),
///   infinity (`8e999e999`) and [`nonfinite_literal_token`] (`7<n>e999e999`) tokens, and it
///   never ends in `e0`, [`computed_float_token`]'s suffix;
/// - three digits per byte is a fixed width, so a text has exactly one token and the decode needs
///   no length prefix. The text is not restricted to ASCII: a tag-forced scalar can be anything.
///
/// Only a number read through an index built over bridge text decodes one
/// (`JsonNumber::bridge_spelling`, #3034); the same bytes in a user document stay an ordinary
/// malformed number.
#[must_use]
pub(crate) fn spelling_token(text: &str) -> String {
    encode_spelling('6', text)
}

/// [`spelling_token`] for a spelling that was written as an **integer** and that the text alone
/// reads as a float: `5` for the leading digit, then the same bytes (#6927).
///
/// A zero-padded `08` or `09` is the integer 8 of an explicit `!!int 08` and the float 8.0 of a
/// plain one, and both carry the same text; the reader that decodes the text (`08` is a float,
/// #6866) cannot tell them apart. The leading `5` keeps this apart from every other token
/// family (`6` spelling, `7` document non-finite, `8`/`9` computed non-finite), so a decode
/// knows the kind without a second look at the text. Only a yq spelled integer is written under
/// it, and only one the text would misread.
#[must_use]
pub(crate) fn int_spelling_token(text: &str) -> String {
    encode_spelling('5', text)
}

/// [`spelling_token`] for a spelling that was written as a **float** and that the text alone
/// reads as an integer: `4` for the leading digit, then the same bytes (#6958).
///
/// An underscored `1_000` is the integer 1000 of `!!int 1_000` and the float 1000.0 of
/// `!!float 1_000`, with the same text; the reader that decodes the text (`1_000` is an integer)
/// cannot tell them apart, the counterpart of [`int_spelling_token`]. The leading `4` keeps it
/// apart from every other family (`5` integer spelling, `6` spelling, `7` document non-finite,
/// `8`/`9` computed non-finite). Only an underscored yq float is written under it.
#[must_use]
pub(crate) fn float_spelling_token(text: &str) -> String {
    encode_spelling('4', text)
}

fn encode_spelling(lead: char, text: &str) -> String {
    use core::fmt::Write;
    let mut token = String::with_capacity(1 + text.len() * 3 + SPELLING_TOKEN_SUFFIX.len());
    token.push(lead);
    for byte in text.bytes() {
        // Infallible: writing to a `String`.
        let _ = write!(token, "{byte:03}");
    }
    token.push_str(SPELLING_TOKEN_SUFFIX);
    token
}

/// Decodes a [`spelling_token`], `None` for anything else -- the one definition of the shape,
/// spelling only like [`parse_computed_float_token`].
///
/// Strict: only what [`spelling_token`] writes decodes (a leading `6`, the suffix, digits in
/// whole triples each at most `255`, and bytes that are UTF-8), so the decode of a token and the
/// token of a decode agree and a near-miss is never half-read.
#[must_use]
pub(crate) fn parse_spelling_token(bytes: &[u8]) -> Option<String> {
    decode_spelling(b"6", bytes)
}

/// Decodes an [`int_spelling_token`] to its text, `None` for anything else.
#[must_use]
pub(crate) fn parse_int_spelling_token(bytes: &[u8]) -> Option<String> {
    decode_spelling(b"5", bytes)
}

/// Decodes a [`float_spelling_token`] to its text, `None` for anything else.
#[must_use]
pub(crate) fn parse_float_spelling_token(bytes: &[u8]) -> Option<String> {
    decode_spelling(b"4", bytes)
}

fn decode_spelling(lead: &[u8], bytes: &[u8]) -> Option<String> {
    let digits = bytes
        .strip_prefix(lead)?
        .strip_suffix(SPELLING_TOKEN_SUFFIX.as_bytes())?;
    if digits.len() % 3 != 0 || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let text = digits
        .chunks_exact(3)
        .map(|triple| {
            let value = u32::from(triple[0] - b'0') * 100
                + u32::from(triple[1] - b'0') * 10
                + u32::from(triple[2] - b'0');
            u8::try_from(value).ok()
        })
        .collect::<Option<Vec<u8>>>()?;
    String::from_utf8(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jq::JqSemantics;

    /// #1071: a document non-finite's bridge token round-trips every spelling, and decodes
    /// nothing else -- not the NaN/infinity tokens, not a computed-float token, not a
    /// padded or out-of-range index.
    #[test]
    fn nonfinite_literal_token_round_trips_1071() {
        for (i, literal) in crate::yaml::NONFINITE_LITERALS.iter().enumerate() {
            let token = nonfinite_literal_token(i);
            assert!(
                token.parse::<f64>().is_err() && token.parse::<i64>().is_err(),
                "{token}"
            );
            assert_eq!(
                parse_nonfinite_literal_token(token.as_bytes()),
                Some(*literal)
            );
        }
        for bytes in [
            "9e999e999",
            "8e999e999",
            "-8e999e999",
            "1e0e0",
            "7e999e999",
            "712e999e999",
            "7012e999e999",
            "707e999e999",
            "7e999e999e999",
            "7-1e999e999",
            "70e999e998",
            "",
        ] {
            assert_eq!(
                parse_nonfinite_literal_token(bytes.as_bytes()),
                None,
                "{bytes}"
            );
        }
    }

    /// #2802: a scalar's spelling round-trips through its bridge token for every shape yq
    /// resolves and then some -- and the token is never a number to `str::parse`, so no document
    /// literal can spell it.
    #[test]
    fn spelling_token_round_trips_2802() {
        for text in [
            "~",
            "Null",
            "NULL",
            "True",
            "TRUE",
            "False",
            "yes",
            "0x1f",
            "0X1F",
            "0o17",
            "01",
            "007",
            "+5",
            "+2.0",
            "2.",
            ".5",
            "-.5",
            "1_000",
            "1e3",
            "1E+3",
            "-0x10",
            "",
            "a",
            "é",
            "日本",
            "\u{1F600}",
        ] {
            let token = spelling_token(text);
            assert!(
                token.parse::<f64>().is_err() && token.parse::<i64>().is_err(),
                "{token}"
            );
            assert!(!is_valid_number(token.as_bytes()), "{token}");
            assert!(token.as_bytes()[0].is_ascii_digit(), "{token}");
            assert!(
                token.bytes().all(|b| b.is_ascii_digit() || b == b'e'),
                "{token}"
            );
            assert_eq!(
                parse_spelling_token(token.as_bytes()).as_deref(),
                Some(text),
                "{token}"
            );
        }
        assert_eq!(spelling_token(""), "6e999e999");
        assert_eq!(spelling_token("~"), "6126e999e999");
        assert_eq!(spelling_token("0x1f"), "6048120049102e999e999");
    }

    /// #2802: nothing but a token decodes, and the token keeps clear of the other bridge tokens
    /// in both directions -- each of theirs is rejected here, and this one is rejected by each of
    /// theirs.
    #[test]
    fn parse_spelling_token_rejects_everything_else_2802() {
        for text in [
            // The other bridge tokens.
            "9e999e999",
            "8e999e999",
            "-8e999e999",
            "9e999e999e1",
            "1e0e0",
            "7e999e999",
            "70e999e999",
            // Near misses: no prefix, wrong prefix, no suffix, partial triple, non-digit,
            // a triple past 255, a sign, bytes that are not UTF-8.
            "126e999e999",
            "7126e999e999",
            "6126",
            "6126e999e99",
            "61e999e999",
            "6126ee999e999",
            "6256e999e999",
            "6999e999e999",
            "6-26e999e999",
            "6+26e999e999",
            "6 26e999e999",
            "6126e999e999e999",
            "6255e999e999",
            "6195e999e999",
            "",
            "6",
            "+6126e999e999",
            "6126e999e9990",
        ] {
            assert_eq!(parse_spelling_token(text.as_bytes()), None, "{text}");
        }
        for text in ["", "~", "0x1f", "\u{1F600}"] {
            let token = spelling_token(text);
            assert_eq!(parse_nonfinite_literal_token(token.as_bytes()), None);
            assert_eq!(parse_computed_float_token(token.as_bytes()), None);
        }
    }

    // ========================================================================
    // computed-float token tests (#2902)
    // ========================================================================

    /// #6958: a float whose text reads as an integer crosses under its own token family, apart
    /// from the plain spelling (`6`) and the integer's (`5`).
    #[test]
    fn float_spelling_token_is_its_own_family_6958() {
        for text in ["1_000", "1_0.5", "0_8", "1_0e1_0"] {
            let token = float_spelling_token(text);
            assert!(token.starts_with('4'), "{token}");
            assert_eq!(
                parse_float_spelling_token(token.as_bytes()).as_deref(),
                Some(text)
            );
            assert_eq!(parse_spelling_token(token.as_bytes()), None, "{token}");
            assert_eq!(parse_int_spelling_token(token.as_bytes()), None, "{token}");
            assert_eq!(
                parse_float_spelling_token(spelling_token(text).as_bytes()),
                None
            );
            assert_eq!(
                parse_float_spelling_token(int_spelling_token(text).as_bytes()),
                None
            );
        }
        assert_eq!(float_spelling_token("1_000"), "4049095048048048e999e999");
    }

    /// #9106: every null and boolean spelling crosses the bridge as a token of its own family, and a
    /// text with no place in the table has none.
    #[test]
    fn scalar_spelling_token_round_trips_9106() {
        use crate::jq::ScalarKind;
        for (kind, text) in SCALAR_SPELLINGS {
            let token = scalar_spelling_token(kind, text).expect("a spelling in the table");
            assert!(token.ends_with(NONFINITE_LITERAL_TOKEN_SUFFIX), "{token}");
            assert_eq!(
                parse_scalar_spelling_token(token.as_bytes()),
                Some((kind, text)),
                "{token}"
            );
            assert!(token.parse::<f64>().is_err(), "{token}");
            assert_eq!(parse_nonfinite_literal_token(token.as_bytes()), None);
            assert_eq!(parse_spelling_token(token.as_bytes()), None);
            assert_eq!(parse_int_spelling_token(token.as_bytes()), None);
            assert_eq!(parse_float_spelling_token(token.as_bytes()), None);
        }
        assert_eq!(scalar_spelling_token(ScalarKind::Null, "null"), None);
        assert_eq!(scalar_spelling_token(ScalarKind::Null, "zzz"), None);
        assert_eq!(scalar_spelling_token(ScalarKind::True, "~"), None);
        for other in [
            "3",
            "30",
            "38e999e999",
            "3e999e999",
            "31e999",
            "31e999e9990",
            &nonfinite_literal_token(0),
            &spelling_token("~"),
        ] {
            assert_eq!(
                parse_scalar_spelling_token(other.as_bytes()),
                None,
                "{other}"
            );
        }
    }

    /// #6927: the integer's spelling token round-trips like the plain one, decodes only under
    /// its own leading digit, and is no number to `str::parse`.
    #[test]
    fn int_spelling_token_is_its_own_family_6927() {
        for text in ["08", "09", "0018", "-09"] {
            let token = int_spelling_token(text);
            assert!(token.starts_with('5'), "{token}");
            assert!(token.parse::<f64>().is_err() && token.parse::<i64>().is_err());
            assert_eq!(
                parse_int_spelling_token(token.as_bytes()).as_deref(),
                Some(text)
            );
            // Neither family decodes the other's token.
            assert_eq!(parse_spelling_token(token.as_bytes()), None, "{token}");
            assert_eq!(
                parse_int_spelling_token(spelling_token(text).as_bytes()),
                None
            );
        }
        assert_eq!(int_spelling_token("08"), "5048056e999e999");
        // No other family's decoder reads it, and it reads none of theirs.
        let token = int_spelling_token("08");
        assert_eq!(parse_nonfinite_literal_token(token.as_bytes()), None);
        assert_eq!(parse_computed_float_token(token.as_bytes()), None);
        assert_eq!(parse_computed_int_token(token.as_bytes()), None);
        for other in [
            "9e999e999",
            "8e999e999",
            "7e999e999",
            &nonfinite_literal_token(0),
            &computed_float_token(1.5),
        ] {
            assert_eq!(parse_int_spelling_token(other.as_bytes()), None, "{other}");
        }
    }

    /// Load-bearing for #2902, the same way
    /// `test_nan_sentinel_is_unparseable_as_a_real_number` is for #472: the
    /// token is only safe to reserve because no legitimately formatted
    /// number can ever spell it -- both parses must fail, and it must still
    /// be a number span to the semi-index scanner (digit-leading, drawn from
    /// `[0-9.eE+-]`).
    #[test]
    fn computed_float_token_is_unparseable_as_a_real_number_2902() {
        for f in [
            0.0,
            -0.0,
            1.0,
            0.1 + 0.2,
            5e-6,
            2e16,
            1e300,
            f64::MAX,
            5e-324,
        ] {
            let token = computed_float_token(f);
            assert!(token.parse::<f64>().is_err(), "{token}");
            assert!(token.parse::<i64>().is_err(), "{token}");
            assert!(!is_valid_number(token.as_bytes()), "{token}");
        }
        // That the semi-index scanner captures the token whole is pinned
        // against the scanner itself, in `json/light.rs`
        // (`json_number_decodes_the_computed_float_token_2902`), rather than
        // by re-spelling its character class here.
        assert_eq!(computed_float_token(1.0), "1e0e0");
        assert_eq!(computed_float_token(2e16), "2e16e0");
        assert_eq!(computed_float_token(-0.5), "-5e-1e0");
    }

    /// The decode is bit-exact, including the sign of zero and both
    /// subnormal and maximal magnitudes -- the reparse must hand back the
    /// very `f64` the bridge was given, not a nearby one.
    #[test]
    fn computed_float_token_round_trips_bit_exactly_2902() {
        for f in [
            0.0,
            -0.0,
            1.0,
            -1.0,
            0.1 + 0.2,
            5e-6,
            2e16,
            1e300,
            f64::MIN_POSITIVE,
            5e-324,
            f64::MAX,
            -f64::MAX,
        ] {
            let token = computed_float_token(f);
            let back = parse_computed_float_token(token.as_bytes())
                .unwrap_or_else(|| panic!("{token} must decode"));
            assert_eq!(back.to_bits(), f.to_bits(), "{token}");
        }
    }

    /// #6275: the computed-integer token is reserved the way the float one is: neither number
    /// parse reads it, no valid JSON number spells it, and the decode is exact over the whole
    /// `i64` range.
    #[test]
    fn computed_int_token_round_trips_and_is_no_real_number_6275() {
        for n in [
            0i64,
            1,
            -1,
            7,
            -7,
            1000,
            1 << 53,
            -(1 << 53),
            i64::MAX,
            i64::MIN,
        ] {
            let token = computed_int_token(n);
            assert!(token.parse::<f64>().is_err(), "{token}");
            assert!(token.parse::<i64>().is_err(), "{token}");
            assert!(!is_valid_number(token.as_bytes()), "{token}");
            assert_eq!(
                parse_computed_int_token(token.as_bytes()),
                Some(n),
                "{token}"
            );
            assert_eq!(
                parse_computed_float_token(token.as_bytes()),
                None,
                "{token}"
            );
        }
        assert_eq!(computed_int_token(2), "2e0e1");
        assert_eq!(computed_int_token(-7), "-7e0e1");
        // Neither token reads as the other, and nothing else reads as an integer token.
        assert_eq!(
            parse_computed_int_token(computed_float_token(2.0).as_bytes()),
            None
        );
        for text in [
            "",
            "e0e1",
            "-e0e1",
            "2",
            "2e0",
            "2e0e0",
            "2e0e1e0",
            "+2e0e1",
            "2.5e0e1",
            "--2e0e1",
            "2e0e11",
            " 2e0e1",
            "2e0e1 ",
            "0x2e0e1",
            "92233720368547758080e0e1",
        ] {
            assert_eq!(parse_computed_int_token(text.as_bytes()), None, "{text:?}");
        }
    }

    /// Nothing but a token decodes: a genuine literal that happens to end in
    /// `e0` has no exponent left once the suffix is gone, the overflow
    /// sentinels keep their own decoders, and a token with a non-finite or
    /// malformed remainder is not one either.
    #[test]
    fn parse_computed_float_token_rejects_everything_else_2902() {
        for text in [
            "1e0",
            "10e0",
            "1",
            "1.0",
            "1e0e00",
            "e0",
            "1ee0",
            "9e999e999",
            "8e999e999",
            "-8e999e999",
            "1e999e0",
            "1e0e0e0",
            "",
            "e0e0",
            "+1e0e0",
        ] {
            assert_eq!(parse_computed_float_token(text.as_bytes()), None, "{text}");
        }
    }

    // ========================================================================
    // validate_jq_lenient tests (#2052)
    // ========================================================================

    /// The four spellings jq accepts and RFC 8259 does not: strict mode
    /// rejects each, lenient mode accepts each. Every expectation captured
    /// from `/usr/bin/jq` 1.7.1 via `jq -nc --argjson x <value> '$x'`.
    #[test]
    fn jq_lenient_accepts_exactly_the_four_documented_leniencies_2052() {
        for s in [
            // redundant leading zero (#1094)
            "007",
            "00",
            "00.5",
            "01",
            "-01",
            "-00",
            "007e5",
            "00e5",
            "0099999999999999999999999",
            // elided integer part (#2240)
            ".5",
            "-.5",
            ".05",
            ".0",
            ".5e3",
            // fraction elided before an exponent (#2240)
            "1.e5",
            "1.E5",
            "007.e5",
            // lone low surrogate escape (#2012)
            r#""\udc00""#,
            r#""\uDFFF""#,
            r#""a\udc00b""#,
            // and all of them at once, the composition #2012's own retry got
            // wrong before it was fixed
            r#"[007,"\udc00",.5,1.e5]"#,
            // leading `+` (#2877), composing with every escape above
            "+1",
            "+0",
            "+01",
            "+.5",
            "+1.500",
            "+1e400",
            "+1.e5",
            "+.5e3",
            "+007.e5",
            r#"[+007,"\udc00",+.5,+1.e5]"#,
            // decNumber's special values (#2877)
            "nan",
            "NaN",
            "nAn",
            "-nan",
            "+nan",
            "nan0",
            "nan000",
            "sNaN",
            "SNAN00",
            "-sNaN",
            "inf",
            "INF",
            "Infinity",
            "iNfInItY",
            "-Infinity",
            "+inf",
            "[nan,+1]",
            r#"{"a":Infinity,"b":[sNaN,-inf]}"#,
        ] {
            assert!(
                validate(s.as_bytes()).is_err(),
                "strict mode must still reject: {s:?}"
            );
            assert!(
                validate_jq_lenient(s.as_bytes()).is_ok(),
                "lenient mode must accept: {s:?}"
            );
        }
    }

    /// Lenient mode moves nothing else. The first group is rejected by jq
    /// too; the second is every way the #2877 word and sign gates can fail
    /// to fire -- each row captured as `Invalid numeric literal` (or
    /// `Invalid literal`) from jq 1.7.1. (A bare trailing dot used to be a
    /// third group, rule 4c; it is accepted since #6052 and pinned below.)
    #[test]
    fn jq_lenient_rejects_everything_outside_the_four_leniencies_2052() {
        for s in [
            // jq rejects these too
            r#""\ud800""#,
            r#"{"a":1,}"#,
            "[1,]",
            "1 2",
            "1e",
            "0x10",
            "'a'",
            "1.2.3",
            "1_000",
            ".",
            "-.",
            "-",
            ".e5",
            "..5",
            "1.e",
            ".5.",
            "0..5",
            "\"tab\tin\"",
            "[,]",
            "{,}",
            "1.5.",
            "1..",
            "5.x",
            "+.",
            "+-5.",
            // #2877: not decNumber's words, not a peelable `+`
            "nana",
            "nanx",
            "nan.",
            "nan1.5",
            "nan1e3",
            "nan-1",
            "nan(1)",
            "qnan",
            "ssnan",
            "nA",
            "infin",
            "infinit",
            "Infinite",
            "infinity1",
            "inf1",
            "sinf",
            "infx",
            "infinityx",
            "1nan",
            "+0x10",
            "+",
            "++1",
            "+-1",
            "-+1",
            "+ 1",
            "+e5",
            "-nope",
            "-snan.",
            "[nanx]",
            "[+]",
            "{nan:1}",
            "[nan1.5,2]",
            // the reindex bridge's own tokens are never user-writable
            "+9e999e999",
            "+1e0e0",
        ] {
            assert!(
                validate_jq_lenient(s.as_bytes()).is_err(),
                "lenient mode must reject: {s:?}"
            );
        }
    }

    /// Ordinary RFC 8259 documents are unaffected: whatever strict mode
    /// accepts, lenient mode accepts identically -- the mode only ever
    /// *widens*, so a leniency bug cannot narrow the base grammar.
    #[test]
    fn jq_lenient_accepts_everything_strict_mode_does_2052() {
        for s in [
            "null",
            "true",
            "false",
            "0",
            "-0",
            "42",
            "-42",
            "0.0",
            "1e10",
            "1E+10",
            "-1.5e-3",
            r#""x""#,
            r#""é""#,
            r#""😀""#,
            "[]",
            "{}",
            "[1,2,3]",
            r#"{"a":[1,{"b":2.5}],"c":null}"#,
            " 1 ",
            "1.500",
            "99999999999999999",
        ] {
            assert_eq!(
                validate(s.as_bytes()).is_ok(),
                validate_jq_lenient(s.as_bytes()).is_ok(),
                "strict and lenient must agree on: {s:?}"
            );
            assert!(validate_jq_lenient(s.as_bytes()).is_ok(), "{s:?}");
        }
    }

    /// The accept-set must equal what the decoder materializes, or an
    /// admitted spelling becomes a #1247 "validated, then failed to decode"
    /// error one layer down. `from_number_bytes` is that decoder's number
    /// half, and it routes the two dot leniencies through this module's own
    /// [`has_leading_dot`]/[`has_trailing_dot_before_exponent`] gates -- so
    /// this asserts the two agree rather than assuming it.
    #[test]
    fn jq_lenient_accept_set_matches_the_decoder_2052() {
        use crate::jq::OwnedValue;
        for s in [
            "007",
            "00",
            "00.5",
            "01",
            "-01",
            "007e5",
            ".5",
            "-.5",
            ".05",
            ".0",
            ".5e3",
            "1.e5",
            "1.E5",
            "0099999999999999999999999",
            "42",
            "-1.5e-3",
            "1e400",
            // #6052: a bare trailing dot, jq's `5`, `7`, `0` and `99999999999999999`
            "5.",
            "-5.",
            "1.",
            "0.",
            "007.",
            "+5.",
            "+007.",
            "99999999999999999.",
            // #2877
            "+1",
            "+01",
            "+.5",
            "+1.500",
            "+1e400",
            "+007.e5",
            "nan",
            "-nan",
            "NaN0",
            "sNaN",
            "SNAN00",
            "inf",
            "Infinity",
            "-Infinity",
            "+inf",
        ] {
            assert!(
                validate_jq_lenient(s.as_bytes()).is_ok(),
                "test bug -- not a lenient-accepted spelling: {s:?}"
            );
            assert!(
                matches!(
                    OwnedValue::from_number_bytes::<JqSemantics>(s.as_bytes()),
                    OwnedValue::Int(_) | OwnedValue::Float(_) | OwnedValue::NumberLiteral(..)
                ),
                "validator admits a number the decoder does not read as one: {s:?}"
            );
        }
    }

    /// #6052: jq reads a bare trailing dot as the integer and prints it as one. The literal the
    /// decoder keeps is the digits -- `99999999999999999.` was `100000000000000000` while the dot
    /// went to the lossy `f64` fallback, which is why rule 4c refused it. Each row captured from
    /// jq 1.7.1 (`printf %s <tok> | jq -c .`, and `fromjson` and `--argjson` agree).
    #[test]
    fn a_bare_trailing_dot_is_the_integer_6052() {
        use crate::jq::OwnedValue;
        for (s, literal) in [
            ("5.", "5"),
            ("-5.", "-5"),
            ("0.", "0"),
            ("-0.", "-0"),
            ("007.", "7"),
            ("+5.", "5"),
            ("99999999999999999.", "99999999999999999"),
            ("-99999999999999999.", "-99999999999999999"),
            ("100000000000000000000.", "100000000000000000000"),
        ] {
            assert!(validate_jq_lenient(s.as_bytes()).is_ok(), "{s:?}");
            assert_eq!(
                OwnedValue::from_number_bytes::<JqSemantics>(s.as_bytes())
                    .number_str()
                    .as_deref(),
                Some(literal),
                "{s:?}"
            );
        }
        for s in ["[5.]", r#"{"a":5.}"#, "[1., 2.]", "1. ", " 1."] {
            assert!(validate_jq_lenient(s.as_bytes()).is_ok(), "{s:?}");
        }
        // Not a number token in jq either: no integer part, a second dot, a trailing letter.
        for s in [".", "-.", "+.", "1.5.", "1..", "1.x", "[1.x]"] {
            assert!(validate_jq_lenient(s.as_bytes()).is_err(), "{s:?}");
        }
        // Strict mode keeps RFC 8259.
        assert!(validate(b"5.").is_err());
    }

    // ========================================================================
    // jq_special_number / strip_leading_plus / is_preservable_number_literal
    // tests (#2877)
    // ========================================================================

    /// The decNumber word grammar, both columns captured from `/usr/bin/jq`
    /// 1.7.1 (`printf '[%s]' <tok> | jq -c .` and the bare top-level form
    /// agree on every row).
    #[test]
    fn jq_special_number_is_decnumbers_grammar_2877() {
        for s in [
            "nan", "NaN", "nAn", "NAN", "-nan", "+nan", "nan0", "nan000", "sNaN", "snan", "SNAN",
            "-sNaN", "+sNaN", "sNaN0", "-snan00",
        ] {
            assert!(
                jq_special_number(s.as_bytes()).is_some_and(f64::is_nan),
                "expected NaN: {s:?}"
            );
        }
        for s in [
            "inf",
            "Inf",
            "INF",
            "infinity",
            "INFINITY",
            "iNfInItY",
            "+inf",
            "+Infinity",
        ] {
            assert_eq!(
                jq_special_number(s.as_bytes()),
                Some(f64::INFINITY),
                "{s:?}"
            );
        }
        for s in ["-inf", "-Infinity", "-INF"] {
            assert_eq!(
                jq_special_number(s.as_bytes()),
                Some(f64::NEG_INFINITY),
                "{s:?}"
            );
        }
        for s in [
            "",
            "+",
            "-",
            "s",
            "n",
            "na",
            "nA",
            "nana",
            "nanx",
            "nan.",
            // A payload (#7522): jq 1.8.2 refuses it (CVE-2024-53427), 1.7.1 reads it.
            "nan1",
            "NaN123",
            "nan0012",
            "NaN01",
            "SNAN12",
            "sNaN1",
            "-sNaN12",
            "+NaN1",
            "nan1.5",
            "nan1e3",
            "nan-1",
            "nan(1)",
            "nan()",
            "qnan",
            "ssnan",
            "infin",
            "infinit",
            "Infinite",
            "infinity1",
            "inf1",
            "sinf",
            "infx",
            "infinityx",
            "1nan",
            "1",
            "-1",
            "+1",
            "1e5",
            "9e999e999",
            "8e999e999",
            "1e0e0",
            "null",
            "true",
            "nul",
            "nan 1",
            " nan",
            "nan ",
        ] {
            assert_eq!(jq_special_number(s.as_bytes()), None, "must reject: {s:?}");
        }
    }

    #[test]
    fn strip_leading_plus_peels_only_before_a_digit_or_dot_2877() {
        for (s, unsigned) in [
            ("+1", "1"),
            ("+0", "0"),
            ("+01", "01"),
            ("+.5", ".5"),
            ("+1.500", "1.500"),
            ("+1e400", "1e400"),
            ("+007.e5", "007.e5"),
            ("+5.", "5."),
            ("+1.2.3", "1.2.3"),
            ("+9e999e999", "9e999e999"),
        ] {
            assert_eq!(
                strip_leading_plus(s.as_bytes()),
                Some(unsigned.as_bytes()),
                "{s:?}"
            );
        }
        for s in [
            "+",
            "++1",
            "+-1",
            "-+1",
            "-1",
            "1",
            "+nan",
            "+inf",
            "+Infinity",
            "+e5",
            "+x",
            "+ 1",
            "",
        ] {
            assert_eq!(
                strip_leading_plus(s.as_bytes()),
                None,
                "must not peel: {s:?}"
            );
        }
    }

    /// `+X` is preservable exactly when `X` is: the peel and the four gates
    /// compose. A bare trailing dot is not a preservable literal *as written*; the funnels drop
    /// it first ([`strip_bare_trailing_dot`], #6052), so it rides along as not preservable.
    #[test]
    fn is_preservable_number_literal_names_the_four_gates_2877() {
        for s in [
            "0", "42", "-1.5e-3", "1.500", "1e400", "007", "-007e5", "007.500", ".5", "-.5", ".05",
            "1.e5", "1.E5", "007.e5", "007.e999",
        ] {
            assert!(is_preservable_number_literal(s.as_bytes()), "{s:?}");
            let plus = format!("+{s}");
            assert_eq!(
                strip_leading_plus(plus.as_bytes()).is_some_and(is_preservable_number_literal),
                !s.starts_with('-'),
                "`+X` must follow `X`: {plus:?}"
            );
        }
        for s in [
            "",
            "+1",
            "-",
            ".",
            "-.",
            "1.",
            "5.",
            "007.",
            "1.2.3",
            "1e",
            "1e0e0",
            "9e999e999",
            "nan",
            "inf",
            "Infinity",
            "0x10",
            "1_000",
            "e5",
            ".e5",
        ] {
            assert!(!is_preservable_number_literal(s.as_bytes()), "{s:?}");
        }
    }

    // ========================================================================
    // is_valid_number tests (#957/#966)
    // ========================================================================

    #[test]
    fn is_valid_number_accepts_full_rfc_8259_grammar() {
        for s in [
            "0", "-0", "42", "-42", "0.0", "2.0", "-2.5", "0.50", "1e10", "1E10", "1e+10", "1e-10",
            "-1.5e-3", "0e0",
        ] {
            assert!(is_valid_number(s.as_bytes()), "expected valid: {s:?}");
        }
    }

    #[test]
    fn is_valid_number_rejects_lenient_semi_index_spans() {
        // These are exactly the spans #966 found the semi-index scanner
        // over-accepting as a single number token.
        for s in ["007", "1.2.3", "1-2", "1.", ".5", "1e", "-", "1e+", ""] {
            assert!(!is_valid_number(s.as_bytes()), "expected invalid: {s:?}");
        }
    }

    #[test]
    fn valid_number_str_is_is_valid_number_as_text() {
        // #7287: `Some` exactly when `is_valid_number` accepts, and then the same text
        // `str::from_utf8` reads.
        for bytes in [
            &b"0"[..],
            b"-0",
            b"1",
            b"-3.14e10",
            b"1E+2",
            b"1e-2",
            b"0.000000",
            b"123456789012345678.9",
            b"007",
            b"1.2.3",
            b"1.",
            b".5",
            b"+1",
            b"-",
            b"",
            b"1e",
            b"42x",
            b"42 ",
            b"nan",
            "\u{0663}".as_bytes(),
            b"\xff",
            b"1\xff",
        ] {
            let expected = is_valid_number(bytes).then(|| core::str::from_utf8(bytes).unwrap());
            assert_eq!(valid_number_str(bytes), expected, "{bytes:?}");
        }
    }

    #[test]
    fn is_valid_number_rejects_trailing_garbage() {
        // The whole slice must be one number -- this differs from
        // `Validator::validate_number`, which only needs a number to start
        // at the current position (a sibling `,`/`}` may legitimately
        // follow within a larger document).
        assert!(!is_valid_number(b"42x"));
        assert!(!is_valid_number(b"42 "));
    }

    // ========================================================================
    // Valid JSON tests
    // ========================================================================

    #[test]
    fn test_valid_null() {
        assert!(validate(b"null").is_ok());
    }

    #[test]
    fn test_valid_true() {
        assert!(validate(b"true").is_ok());
    }

    #[test]
    fn test_valid_false() {
        assert!(validate(b"false").is_ok());
    }

    #[test]
    fn test_valid_empty_object() {
        assert!(validate(b"{}").is_ok());
    }

    #[test]
    fn test_valid_empty_array() {
        assert!(validate(b"[]").is_ok());
    }

    #[test]
    fn test_valid_simple_object() {
        assert!(validate(br#"{"key": "value"}"#).is_ok());
    }

    #[test]
    fn test_valid_simple_array() {
        assert!(validate(b"[1, 2, 3]").is_ok());
    }

    #[test]
    fn test_valid_nested() {
        assert!(validate(br#"{"arr": [1, {"nested": true}]}"#).is_ok());
    }

    #[test]
    fn test_valid_string_escapes() {
        assert!(validate(br#""hello\nworld""#).is_ok());
        assert!(validate(br#""tab\there""#).is_ok());
        assert!(validate(br#""quote\"here""#).is_ok());
        assert!(validate(br#""backslash\\here""#).is_ok());
        assert!(validate(br#""slash\/here""#).is_ok());
        assert!(validate(br#""controls\b\f\r""#).is_ok());
    }

    #[test]
    fn test_valid_unicode_escape() {
        assert!(validate(br#""\u0041""#).is_ok()); // 'A'
        assert!(validate(br#""\u00e9""#).is_ok()); // 'é'
        assert!(validate(br#""\u4e2d""#).is_ok()); // '中'
    }

    #[test]
    fn test_valid_surrogate_pair() {
        // U+1F600 (😀) encoded as surrogate pair
        assert!(validate(br#""\uD83D\uDE00""#).is_ok());
    }

    #[test]
    fn test_valid_numbers() {
        assert!(validate(b"0").is_ok());
        assert!(validate(b"123").is_ok());
        assert!(validate(b"-456").is_ok());
        assert!(validate(b"3.14159").is_ok());
        assert!(validate(b"-0.5").is_ok());
        assert!(validate(b"1e10").is_ok());
        assert!(validate(b"1E10").is_ok());
        assert!(validate(b"1e+10").is_ok());
        assert!(validate(b"1e-10").is_ok());
        assert!(validate(b"2.5e3").is_ok());
        assert!(validate(b"-1.23e-45").is_ok());
    }

    #[test]
    fn test_valid_whitespace() {
        assert!(validate(b"  null  ").is_ok());
        assert!(validate(b"\t\n\r null \t\n\r ").is_ok());
        assert!(validate(b"{ \"key\" : \"value\" }").is_ok());
        assert!(validate(b"[ 1 , 2 , 3 ]").is_ok());
    }

    #[test]
    fn test_valid_utf8() {
        assert!(validate("\"日本語\"".as_bytes()).is_ok());
        assert!(validate("\"émoji: 😀\"".as_bytes()).is_ok());
    }

    // ========================================================================
    // Invalid JSON tests
    // ========================================================================

    #[test]
    fn test_invalid_empty() {
        let err = validate(b"").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedEof { .. }
        ));
    }

    #[test]
    fn test_invalid_whitespace_only() {
        let err = validate(b"   ").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedEof { .. }
        ));
    }

    #[test]
    fn test_invalid_trailing_content() {
        let err = validate(b"null extra").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::TrailingContent));
    }

    #[test]
    fn test_invalid_trailing_comma_object() {
        let err = validate(br#"{"key": "value",}"#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter { found: '}', .. }
        ));
    }

    #[test]
    fn test_invalid_trailing_comma_array() {
        let err = validate(b"[1, 2, 3,]").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter { found: ']', .. }
        ));
    }

    #[test]
    fn test_invalid_leading_zero() {
        let err = validate(b"01").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));

        let err = validate(b"007").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));
    }

    #[test]
    fn test_invalid_leading_plus() {
        let err = validate(b"+1").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::LeadingPlus));
    }

    #[test]
    fn test_invalid_number_trailing_dot() {
        let err = validate(b"1.").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidNumber { .. }
        ));
    }

    #[test]
    fn test_invalid_number_leading_dot() {
        let err = validate(b".5").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter { .. }
        ));
    }

    #[test]
    fn test_invalid_number_empty_exponent() {
        let err = validate(b"1e").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidNumber { .. }
        ));

        let err = validate(b"1e+").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidNumber { .. }
        ));
    }

    #[test]
    fn test_invalid_escape_sequence() {
        let err = validate(br#""\q""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidEscape { sequence: 'q' }
        ));
    }

    /// The byte after `\` (or at any other `UnexpectedCharacter`/`InvalidEscape`
    /// offset) can be the lead byte of a multi-byte UTF-8 sequence; the
    /// reported character must be the real decoded one, not a Latin-1 cast of
    /// its lead byte (#1422).
    #[test]
    fn test_unexpected_character_decodes_multibyte_char_1422() {
        let err = validate("\"\\日\"".as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidEscape { sequence: '日' }
        ));

        let err = validate("{日: 1}".as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter {
                expected: "string key",
                found: '日'
            }
        ));

        let err = validate("{\"a\"日1}".as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter {
                expected: "':'",
                found: '日'
            }
        ));

        let err = validate("[1,2日".as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter {
                expected: "',' or ']'",
                found: '日'
            }
        ));

        let err = validate("{\"a\":1 日}".as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter {
                expected: "',' or '}'",
                found: '日'
            }
        ));

        let err = validate("🎉".as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter {
                expected: "JSON value",
                found: '🎉'
            }
        ));
    }

    #[test]
    fn test_invalid_unicode_escape_short() {
        let err = validate(br#""\u00""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUnicodeEscape { .. }
        ));
    }

    #[test]
    fn test_invalid_unicode_escape_bad_hex() {
        let err = validate(br#""\u00GG""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidUnicodeEscape { .. }
        ));
    }

    #[test]
    fn test_invalid_lone_high_surrogate() {
        let err = validate(br#""\uD83D""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnpairedSurrogate { .. }
        ));
    }

    #[test]
    fn test_invalid_lone_low_surrogate() {
        let err = validate(br#""\uDE00""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnpairedSurrogate { .. }
        ));
    }

    #[test]
    fn test_invalid_bad_surrogate_pair() {
        // High surrogate followed by non-surrogate
        let err = validate(br#""\uD83D\u0041""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnpairedSurrogate { .. }
        ));
    }

    #[test]
    fn test_invalid_control_character() {
        let err = validate(b"\"hello\x00world\"").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::ControlCharacter { byte: 0x00 }
        ));

        let err = validate(b"\"hello\x1Fworld\"").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::ControlCharacter { byte: 0x1F }
        ));
    }

    #[test]
    fn test_invalid_unclosed_string() {
        let err = validate(br#""unclosed"#).unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::UnclosedString));
    }

    #[test]
    fn test_invalid_unclosed_object() {
        let err = validate(br#"{"key": "value""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedEof { .. }
        ));
    }

    #[test]
    fn test_invalid_unclosed_array() {
        let err = validate(b"[1, 2, 3").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedEof { .. }
        ));
    }

    /// A keyword immediately followed by more `[a-z]` is one bad keyword, not a
    /// good keyword plus trailing content.
    ///
    /// This is the constraint that forces `validate_keyword`'s fast path to
    /// look one byte past the literal. Without that lookahead `truex` would
    /// match the `true` prefix and be reported as `UnexpectedCharacter` at the
    /// `x`; the greedy `[a-z]*` slow path reports `InvalidKeyword` at the `t`.
    /// The two differ in kind *and* offset, and the CLI renders both.
    #[test]
    fn test_keyword_prefix_of_longer_run_is_one_bad_keyword() {
        for (input, found, offset) in [
            (&b"truex"[..], "truex", 0),
            (&b"nulll"[..], "nulll", 0),
            (&b"falsey"[..], "falsey", 0),
            (&b"[truex]"[..], "truex", 1),
        ] {
            let err = validate(input).unwrap_err();
            assert_eq!(
                err.kind,
                ValidationErrorKind::InvalidKeyword {
                    found: found.to_string()
                },
                "{}",
                String::from_utf8_lossy(input)
            );
            assert_eq!(
                err.position.offset,
                offset,
                "{}",
                String::from_utf8_lossy(input)
            );
        }
    }

    /// The mirror case: a keyword followed by a non-`[a-z]` byte really is a
    /// complete keyword, so the error belongs to what follows it.
    #[test]
    fn test_keyword_followed_by_non_letter_is_complete() {
        let err = validate(b"true1").unwrap_err();
        assert_eq!(err.kind, ValidationErrorKind::TrailingContent);
        assert_eq!(err.position.offset, 4);

        let err = validate(b"[true1]").unwrap_err();
        assert_eq!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter {
                expected: "',' or ']'",
                found: '1'
            }
        );
        assert_eq!(err.position.offset, 5);

        // And the plain forms still validate.
        for ok in [&b"true"[..], b"false", b"null", b"[true,false,null]"] {
            assert!(validate(ok).is_ok(), "{}", String::from_utf8_lossy(ok));
        }
    }

    #[test]
    fn test_invalid_keyword() {
        let err = validate(b"nul").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidKeyword { .. }
        ));

        let err = validate(b"tru").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidKeyword { .. }
        ));

        let err = validate(b"fals").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidKeyword { .. }
        ));

        // "undefined" starts with 'u' which is not a valid JSON value start
        let err = validate(b"undefined").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter { .. }
        ));
    }

    #[test]
    fn test_invalid_utf8() {
        // Invalid UTF-8 sequence
        let err = validate(b"\"hello\xFF\xFEworld\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
    }

    // ========================================================================
    // Position accuracy tests
    // ========================================================================

    #[test]
    fn test_error_position_single_line() {
        let err = validate(br#"{"key": "value",}"#).unwrap_err();
        assert_eq!(err.position.line, 1);
        assert_eq!(err.position.column, 17); // position of '}'
    }

    #[test]
    fn test_error_position_multiline() {
        let input = b"{\n  \"key\": \"value\",\n}";
        let err = validate(input).unwrap_err();
        assert_eq!(err.position.line, 3);
        assert_eq!(err.position.column, 1); // position of '}' on line 3
    }

    #[test]
    fn test_error_position_crlf() {
        let input = b"{\r\n  \"key\": \"value\",\r\n}";
        let err = validate(input).unwrap_err();
        assert_eq!(err.position.line, 3);
    }

    // ========================================================================
    // RFC 8259 comprehensive coverage tests
    // ========================================================================

    /// RFC 8259 Section 7: All control characters (U+0000 through U+001F) must be escaped.
    #[test]
    fn test_all_control_characters_rejected() {
        for byte in 0x00u8..=0x1F {
            let input = format!("\"hello{}world\"", byte as char);
            let err = validate(input.as_bytes()).unwrap_err();
            assert!(
                matches!(err.kind, ValidationErrorKind::ControlCharacter { byte: b } if b == byte),
                "Control char 0x{byte:02X} should be rejected"
            );
        }
    }

    /// RFC 8259 Section 6: -0 is a valid number.
    #[test]
    fn test_negative_zero() {
        assert!(validate(b"-0").is_ok());
        assert!(validate(b"[-0]").is_ok());
        assert!(validate(br#"{"value": -0}"#).is_ok());
    }

    /// RFC 8259 Section 6: Zero with exponent is valid.
    #[test]
    fn test_zero_with_exponent() {
        assert!(validate(b"0e0").is_ok());
        assert!(validate(b"0E0").is_ok());
        assert!(validate(b"0e+0").is_ok());
        assert!(validate(b"0e-0").is_ok());
        assert!(validate(b"0.0e0").is_ok());
    }

    /// RFC 8259 Section 4: Empty string keys are valid.
    #[test]
    fn test_empty_string_key() {
        assert!(validate(br#"{"": 1}"#).is_ok());
        assert!(validate(br#"{"": ""}"#).is_ok());
        assert!(validate(br#"{"": null, "a": 1}"#).is_ok());
    }

    /// RFC 8259: High surrogate followed by non-\u escape should error.
    #[test]
    fn test_high_surrogate_followed_by_regular_escape() {
        // \uD83D followed by \n (not another \uXXXX)
        let err = validate(br#""\uD83D\n""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnpairedSurrogate { .. }
        ));

        // \uD83D followed by \t
        let err = validate(br#""\uD83D\t""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnpairedSurrogate { .. }
        ));
    }

    /// RFC 8259: High surrogate at end of string should error.
    #[test]
    fn test_high_surrogate_at_string_end() {
        let err = validate(br#""\uD83D""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnpairedSurrogate { .. }
        ));
    }

    /// UTF-8: Standalone continuation bytes (0x80-0xBF) are invalid.
    #[test]
    fn test_invalid_utf8_standalone_continuation() {
        let err = validate(b"\"hello\x80world\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));

        let err = validate(b"\"hello\xBFworld\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
    }

    /// UTF-8: Overlong encodings are invalid (C0, C1 lead bytes).
    #[test]
    fn test_invalid_utf8_overlong_2byte() {
        // C0 80 is overlong encoding of NUL
        let err = validate(b"\"hello\xC0\x80world\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));

        // C1 BF is overlong encoding of U+007F
        let err = validate(b"\"hello\xC1\xBFworld\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
    }

    /// UTF-8: Invalid lead bytes F5-FF are rejected.
    #[test]
    fn test_invalid_utf8_f5_and_above() {
        for lead in 0xF5u8..=0xFF {
            let input = [b'"', b'x', lead, 0x80, 0x80, 0x80, b'"'];
            let err = validate(&input).unwrap_err();
            assert!(
                matches!(err.kind, ValidationErrorKind::InvalidUtf8),
                "Lead byte 0x{lead:02X} should be rejected"
            );
        }
    }

    /// UTF-8: Truncated multi-byte sequences are invalid.
    #[test]
    fn test_invalid_utf8_truncated() {
        // 2-byte sequence truncated (missing continuation)
        let err = validate(b"\"hello\xC2\"").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUtf8
        ));

        // 3-byte sequence truncated (missing 1 continuation)
        let err = validate(b"\"hello\xE0\xA0\"").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUtf8
        ));

        // 4-byte sequence truncated (missing 2 continuations)
        let err = validate(b"\"hello\xF0\x90\"").unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnclosedString | ValidationErrorKind::InvalidUtf8
        ));
    }

    /// UTF-8: Surrogate codepoints encoded directly in UTF-8 (ED A0 80 - ED BF BF) are invalid.
    #[test]
    fn test_invalid_utf8_surrogate_codepoints() {
        // U+D800 encoded as UTF-8: ED A0 80
        let err = validate(b"\"hello\xED\xA0\x80world\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));

        // U+DFFF encoded as UTF-8: ED BF BF
        let err = validate(b"\"hello\xED\xBF\xBFworld\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
    }

    /// UTF-8: Codepoints above U+10FFFF are invalid.
    #[test]
    fn test_invalid_utf8_above_max_codepoint() {
        // F4 90 80 80 would encode U+110000 (above max)
        let err = validate(b"\"hello\xF4\x90\x80\x80world\"").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::InvalidUtf8));
    }

    /// RFC 8259 Section 7: All valid escape sequences.
    #[test]
    fn test_all_valid_escapes() {
        assert!(validate(br#""\"""#).is_ok()); // quotation mark
        assert!(validate(br#""\\""#).is_ok()); // reverse solidus
        assert!(validate(br#""\/""#).is_ok()); // solidus
        assert!(validate(br#""\b""#).is_ok()); // backspace
        assert!(validate(br#""\f""#).is_ok()); // form feed
        assert!(validate(br#""\n""#).is_ok()); // line feed
        assert!(validate(br#""\r""#).is_ok()); // carriage return
        assert!(validate(br#""\t""#).is_ok()); // tab
        assert!(validate(br#""\u0000""#).is_ok()); // unicode escape
    }

    /// RFC 8259: Invalid escape sequences.
    #[test]
    fn test_invalid_escapes() {
        // Common mistakes
        let err = validate(br#""\a""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidEscape { sequence: 'a' }
        ));

        let err = validate(br#""\v""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidEscape { sequence: 'v' }
        ));

        let err = validate(br#""\x00""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidEscape { sequence: 'x' }
        ));

        let err = validate(br#""\0""#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::InvalidEscape { sequence: '0' }
        ));
    }

    /// RFC 8259 Section 6: Number edge cases.
    #[test]
    fn test_number_edge_cases() {
        // Valid edge cases
        assert!(validate(b"0").is_ok());
        assert!(validate(b"-0").is_ok());
        assert!(validate(b"0.0").is_ok());
        assert!(validate(b"-0.0").is_ok());
        assert!(validate(b"1e1").is_ok());
        assert!(validate(b"1E1").is_ok());
        assert!(validate(b"1e+1").is_ok());
        assert!(validate(b"1e-1").is_ok());
        assert!(validate(b"0.1e1").is_ok());
        assert!(validate(b"123456789012345678901234567890").is_ok()); // large integer

        // Invalid: multiple leading zeros
        let err = validate(b"00").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));

        // Invalid: leading zero before digit
        let err = validate(b"01").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));

        // Invalid: negative with leading zero
        let err = validate(b"-01").unwrap_err();
        assert!(matches!(err.kind, ValidationErrorKind::LeadingZero));
    }

    /// RFC 8259: Structural edge cases.
    #[test]
    fn test_structural_edge_cases() {
        // Deeply nested (but valid)
        let deep_array = "[".repeat(100) + &"]".repeat(100);
        assert!(validate(deep_array.as_bytes()).is_ok());

        let deep_object = r#"{"a":"#.repeat(50) + "1" + &"}".repeat(50);
        assert!(validate(deep_object.as_bytes()).is_ok());

        // Empty containers
        assert!(validate(b"{}").is_ok());
        assert!(validate(b"[]").is_ok());
        assert!(validate(b"[[]]").is_ok());
        assert!(validate(b"{{}}").is_err()); // invalid - key required
        assert!(validate(br#"{"a":{}}"#).is_ok());
    }

    /// Issue #151: deeply nested input must return an error instead of
    /// overflowing the stack. Passing at all is the proof — an overflow
    /// would abort the test process.
    #[test]
    fn test_deep_array_errors_instead_of_aborting() {
        let input = "[".repeat(20_000);
        let err = validate(input.as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::NestingTooDeep { .. }
        ));
    }

    #[test]
    fn test_deep_object_errors_instead_of_aborting() {
        let input = r#"{"a":"#.repeat(20_000);
        let err = validate(input.as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::NestingTooDeep { .. }
        ));
    }

    #[test]
    fn test_deep_alternating_errors_instead_of_aborting() {
        let input = r#"[{"a":"#.repeat(10_000);
        let err = validate(input.as_bytes()).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::NestingTooDeep { .. }
        ));
    }

    #[test]
    fn test_nesting_at_cap_validates() {
        let input = "[".repeat(MAX_NESTING_DEPTH) + &"]".repeat(MAX_NESTING_DEPTH);
        assert!(validate(input.as_bytes()).is_ok());
    }

    /// #5688: a caller may raise the ceiling, and learn how deep the walk went.
    #[test]
    fn test_with_max_depth_raises_the_ceiling_and_reports_the_deepest_level() {
        let nested = |n: usize| "[".repeat(n) + &"]".repeat(n);
        let raised_ceiling = MAX_NESTING_DEPTH * 2;
        let hundred = nested(MAX_NESTING_DEPTH - 28);
        let mut at_default = Validator::new(hundred.as_bytes());
        assert!(at_default.validate().is_ok());
        assert_eq!(at_default.deepest(), MAX_NESTING_DEPTH - 28);

        let past_default = nested(MAX_NESTING_DEPTH + 72);
        assert!(validate(past_default.as_bytes()).is_err());
        let mut raised = Validator::new(past_default.as_bytes()).with_max_depth(raised_ceiling);
        assert!(raised.validate().is_ok());
        assert_eq!(raised.deepest(), MAX_NESTING_DEPTH + 72);

        let over = nested(raised_ceiling + 1);
        let err = Validator::new(over.as_bytes())
            .with_max_depth(raised_ceiling)
            .validate()
            .unwrap_err();
        assert_eq!(
            err.kind,
            ValidationErrorKind::NestingTooDeep {
                limit: raised_ceiling
            }
        );
    }

    #[test]
    fn test_nesting_one_past_cap_errors() {
        let input = "[".repeat(MAX_NESTING_DEPTH + 1) + &"]".repeat(MAX_NESTING_DEPTH + 1);
        let err = validate(input.as_bytes()).unwrap_err();
        assert_eq!(err.kind, ValidationErrorKind::NestingTooDeep { limit: 128 });
        // The guard fires at the 129th '[', before it is consumed.
        assert_eq!(err.position.offset, 128);
        assert_eq!(err.position.column, 129);
    }

    /// Sibling containers at the same depth must not accumulate: the
    /// counter is decremented when each container's frame exits, so three
    /// siblings of depth 65 (195 containers total) stay under the cap.
    #[test]
    fn test_wide_but_shallow_nesting_validates() {
        let element = "[".repeat(64) + &"]".repeat(64);
        let input = format!("[{element},{element},{element}]");
        assert!(validate(input.as_bytes()).is_ok());
    }

    /// RFC 8259 Section 2: Whitespace handling.
    #[test]
    fn test_whitespace_edge_cases() {
        // All valid whitespace characters
        assert!(validate(b" null").is_ok());
        assert!(validate(b"\tnull").is_ok());
        assert!(validate(b"\nnull").is_ok());
        assert!(validate(b"\rnull").is_ok());
        assert!(validate(b" \t\n\r null \t\n\r ").is_ok());

        // Whitespace in structures
        assert!(validate(b"{ }").is_ok());
        assert!(validate(b"[ ]").is_ok());
        assert!(validate(br#"{ "a" : 1 }"#).is_ok());
        assert!(validate(b"[ 1 , 2 , 3 ]").is_ok());
    }

    /// RFC 8259: Unicode escape edge cases.
    #[test]
    fn test_unicode_escape_edge_cases() {
        // Lowercase hex
        assert!(validate(br#""\u00ff""#).is_ok());
        // Uppercase hex
        assert!(validate(br#""\u00FF""#).is_ok());
        // Mixed case
        assert!(validate(br#""\u00Ff""#).is_ok());

        // Valid surrogate pair (U+1F600 GRINNING FACE)
        assert!(validate(br#""\uD83D\uDE00""#).is_ok());

        // Multiple surrogate pairs
        assert!(validate(br#""\uD83D\uDE00\uD83D\uDE01""#).is_ok());
    }

    /// RFC 8259: String with all printable ASCII.
    #[test]
    fn test_printable_ascii_in_string() {
        // All printable ASCII (0x20-0x7E) except quote and backslash
        let mut s = String::from("\"");
        for c in 0x20u8..=0x7E {
            if c != b'"' && c != b'\\' {
                s.push(c as char);
            }
        }
        s.push('"');
        assert!(validate(s.as_bytes()).is_ok());
    }

    #[test]
    fn test_validation_error_kind_display() {
        assert_eq!(
            ValidationErrorKind::UnexpectedCharacter {
                expected: "','",
                found: '}'
            }
            .to_string(),
            "expected ',', found '}'"
        );
        assert_eq!(
            ValidationErrorKind::UnexpectedEof { expected: "value" }.to_string(),
            "unexpected end of input, expected value"
        );
        assert_eq!(
            ValidationErrorKind::TrailingContent.to_string(),
            "trailing content after JSON value"
        );
        assert_eq!(
            ValidationErrorKind::UnclosedString.to_string(),
            "unclosed string"
        );
        assert_eq!(
            ValidationErrorKind::InvalidEscape { sequence: 'x' }.to_string(),
            "invalid escape sequence '\\x'"
        );
        assert_eq!(
            ValidationErrorKind::InvalidUnicodeEscape { reason: "bad hex" }.to_string(),
            "invalid unicode escape: bad hex"
        );
        assert_eq!(
            ValidationErrorKind::UnpairedSurrogate { codepoint: 0xD800 }.to_string(),
            "unpaired surrogate \\uD800"
        );
        assert_eq!(
            ValidationErrorKind::ControlCharacter { byte: 0x01 }.to_string(),
            "unescaped control character 0x01"
        );
        assert_eq!(
            ValidationErrorKind::LeadingZero.to_string(),
            "leading zeros not allowed in numbers"
        );
        assert_eq!(
            ValidationErrorKind::LeadingPlus.to_string(),
            "leading plus sign not allowed in numbers"
        );
        assert_eq!(
            ValidationErrorKind::InvalidNumber {
                reason: "no digits"
            }
            .to_string(),
            "invalid number: no digits"
        );
        assert_eq!(
            ValidationErrorKind::InvalidKeyword {
                found: "nul".to_string()
            }
            .to_string(),
            "invalid keyword 'nul' (expected null, true, or false)"
        );
        assert_eq!(
            ValidationErrorKind::InvalidUtf8.to_string(),
            "invalid UTF-8 sequence"
        );
        assert_eq!(
            ValidationErrorKind::NestingTooDeep { limit: 128 }.to_string(),
            "nesting depth exceeds limit of 128"
        );
    }

    #[test]
    fn test_missing_colon_in_object() {
        // Triggers the object-key colon error path.
        let err = validate(br#"{"a" 1}"#).unwrap_err();
        assert!(matches!(
            err.kind,
            ValidationErrorKind::UnexpectedCharacter { .. }
        ));
    }

    // ========================================================================
    // strip_redundant_leading_zeros tests (#1149)
    // ========================================================================

    #[test]
    fn test_strip_redundant_leading_zeros_basic() {
        assert_eq!(strip_redundant_leading_zeros(b"007"), Some(b"7".to_vec()));
        assert_eq!(strip_redundant_leading_zeros(b"-007"), Some(b"-7".to_vec()));
        assert_eq!(
            strip_redundant_leading_zeros(b"007e5"),
            Some(b"7e5".to_vec())
        );
        assert_eq!(
            strip_redundant_leading_zeros(b"007.500"),
            Some(b"7.500".to_vec())
        );
    }

    #[test]
    fn test_strip_redundant_leading_zeros_all_zero_run_collapses_to_one_zero() {
        // An all-zero digit run strips down to a single `0`, not empty.
        assert_eq!(strip_redundant_leading_zeros(b"00"), Some(b"0".to_vec()));
        assert_eq!(strip_redundant_leading_zeros(b"000"), Some(b"0".to_vec()));
        assert_eq!(strip_redundant_leading_zeros(b"-000"), Some(b"-0".to_vec()));
    }

    #[test]
    fn test_strip_redundant_leading_zeros_nothing_to_strip_returns_none() {
        // Bare `0`/`0.x` is already RFC-8259-valid; no allocation, no strip.
        assert_eq!(strip_redundant_leading_zeros(b"0"), None);
        assert_eq!(strip_redundant_leading_zeros(b"-0"), None);
        assert_eq!(strip_redundant_leading_zeros(b"0.5"), None);
        // Ordinary numbers with no leading zero at all.
        assert_eq!(strip_redundant_leading_zeros(b"42"), None);
        assert_eq!(strip_redundant_leading_zeros(b"-42"), None);
        assert_eq!(strip_redundant_leading_zeros(b"7e5"), None);
    }

    #[test]
    fn test_strip_redundant_leading_zeros_non_number_input_returns_none() {
        // No leading digit at all -- not this function's job to validate,
        // just to decline stripping when there's nothing zero-prefixed.
        assert_eq!(strip_redundant_leading_zeros(b""), None);
        assert_eq!(strip_redundant_leading_zeros(b"-"), None);
        assert_eq!(strip_redundant_leading_zeros(b"abc"), None);
        assert_eq!(strip_redundant_leading_zeros(b".5"), None);
    }

    #[test]
    fn test_strip_redundant_leading_zeros_result_may_still_be_invalid() {
        // The stripped result can itself be invalid -- this function only
        // strips, it doesn't validate; callers re-check `is_valid_number`
        // on the result before trusting it (#966's `1.2.3`-style leniency).
        assert_eq!(
            strip_redundant_leading_zeros(b"007.5.3"),
            Some(b"7.5.3".to_vec())
        );
        assert!(!is_valid_number(b"7.5.3"));
    }
}
