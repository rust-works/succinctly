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
/// The rows from `y` on are booleans only under an explicit `!!bool` (#6292): untagged, YAML 1.2
/// reads those words as strings.
const SCALAR_SPELLINGS: [(crate::jq::ScalarKind, &str); 24] = {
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
        (True, "y"),
        (True, "Y"),
        (True, "yes"),
        (True, "Yes"),
        (True, "YES"),
        (True, "on"),
        (True, "On"),
        (True, "ON"),
        (False, "n"),
        (False, "N"),
        (False, "no"),
        (False, "No"),
        (False, "NO"),
        (False, "off"),
        (False, "Off"),
        (False, "OFF"),
    ]
};

/// The token of each [`SCALAR_SPELLINGS`] entry, written out so that a document full of spelled
/// nulls crosses without an allocation per null. The round-trip test ties the two tables together.
const SCALAR_SPELLING_TOKENS: [&str; 24] = [
    "30e999e999",
    "31e999e999",
    "32e999e999",
    "33e999e999",
    "34e999e999",
    "35e999e999",
    "36e999e999",
    "37e999e999",
    "38e999e999",
    "39e999e999",
    "310e999e999",
    "311e999e999",
    "312e999e999",
    "313e999e999",
    "314e999e999",
    "315e999e999",
    "316e999e999",
    "317e999e999",
    "318e999e999",
    "319e999e999",
    "320e999e999",
    "321e999e999",
    "322e999e999",
    "323e999e999",
];

/// The reindex bridge's token for a null or boolean spelled `text` (`~`, an empty value, `True`,
/// #9106): `3`, its place in [`SCALAR_SPELLINGS`], then [`NONFINITE_LITERAL_TOKEN_SUFFIX`]. `None`
/// for a text with no place there (`!!bool maybe`, `!!null x`), which crosses as its canonical value.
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
    let index = scalar_spelling_index(kind, text)?;
    Some(SCALAR_SPELLING_TOKENS[index])
}

fn scalar_spelling_index(kind: crate::jq::ScalarKind, text: &str) -> Option<usize> {
    SCALAR_SPELLINGS
        .iter()
        .position(|&(of, spelling)| of == kind && spelling == text)
}

/// The table's own copy of `text` where it spells `kind`, so that a value built with it is one
/// [`scalar_spelling_token`] can carry.
#[must_use]
pub(crate) fn scalar_spelling(kind: crate::jq::ScalarKind, text: &str) -> Option<&'static str> {
    scalar_spelling_index(kind, text).map(|index| SCALAR_SPELLINGS[index].1)
}

/// Decodes a [`scalar_spelling_token`], `None` for anything else.
#[must_use]
pub(crate) fn parse_scalar_spelling_token(
    bytes: &[u8],
) -> Option<(crate::jq::ScalarKind, &'static str)> {
    let index = bytes
        .strip_prefix(b"3")?
        .strip_suffix(NONFINITE_LITERAL_TOKEN_SUFFIX.as_bytes())?;
    // Digits only, no leading zero: exactly what `SCALAR_SPELLING_TOKENS` holds.
    let index = match *index {
        [ones @ b'0'..=b'9'] => ones - b'0',
        [tens @ b'1'..=b'9', ones @ b'0'..=b'9'] => (tens - b'0') * 10 + (ones - b'0'),
        _ => return None,
    };
    SCALAR_SPELLINGS.get(usize::from(index)).copied()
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
mod tests;
