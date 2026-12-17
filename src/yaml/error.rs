//! YAML parsing errors.
//!
//! Provides detailed error information with byte offsets and line numbers
//! for IDE integration and debugging.

#[cfg(not(test))]
use alloc::string::String;

use core::fmt;

/// Errors that can occur during YAML parsing.
///
/// Marked `#[non_exhaustive]` so a variant can be added or removed without breaking a
/// downstream `match`; add a wildcard arm.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum YamlError {
    /// Tab character used for indentation (YAML forbids tabs).
    TabIndentation {
        /// Line number where tab was found
        line: usize,
        /// Byte offset in input
        offset: usize,
    },

    /// Unexpected character in the given context.
    UnexpectedCharacter {
        /// Byte offset in input
        offset: usize,
        /// The unexpected character
        char: char,
        /// Description of what was expected
        context: &'static str,
    },

    /// A `,`, `]` or `}` where a block node would start, which yq mode refuses (#8905). Printed
    /// as [`Self::UnexpectedCharacter`] with go-yaml's `did not find expected node content`, and
    /// told apart from it by `from_yaml`, which reads the first document alone as yq does.
    FlowIndicatorOpensNode {
        /// Byte offset of the indicator in input
        offset: usize,
        /// The indicator
        char: char,
    },

    /// Text at column 0 below an empty block scalar on a later document's `---` line, which no
    /// `---` starts (#8239). Printed as [`Self::UnexpectedCharacter`] with go-yaml's `did not find
    /// expected <document start>`, and told apart from it by `from_yaml`, which reads the first
    /// document alone as yq does.
    DocumentStartBelowBlockScalar {
        /// Byte offset of the text in input
        offset: usize,
        /// The text's first character
        char: char,
    },

    /// A block collection on a `---` line yq refuses one on (#8681). Printed as
    /// [`Self::UnexpectedCharacter`], and told apart from it by `from_yaml`, which reads the first
    /// document alone as yq does.
    CollectionOnMarkerLine {
        /// Byte offset of the collection in input
        offset: usize,
        /// The collection's first character
        char: char,
        /// go-yaml's description of what is not allowed
        context: &'static str,
    },

    /// Unclosed quote in a string.
    UnclosedQuote {
        /// Byte offset where the quote started
        start_offset: usize,
        /// The quote character (" or ')
        quote_type: char,
    },

    /// Invalid UTF-8 sequence.
    InvalidUtf8 {
        /// Byte offset where invalid UTF-8 starts
        offset: usize,
    },

    /// Invalid anchor name (empty or contains invalid characters).
    InvalidAnchorName {
        /// Byte offset of the anchor
        offset: usize,
        /// Reason for invalidity
        reason: &'static str,
    },

    /// Duplicate anchor definition.
    DuplicateAnchor {
        /// Byte offset of the duplicate anchor
        offset: usize,
        /// The anchor name
        name: String,
    },

    /// Alias reference that would make an anchor's value contain itself.
    AliasCycle {
        /// Byte offset of the alias (`*name`) that closes the cycle
        offset: usize,
        /// The referenced anchor name
        name: String,
    },

    /// Alias referencing an anchor that is not in scope, including a forward
    /// reference (YAML 1.2 §7.1 requires an alias to name a *previous* anchor).
    UnknownAnchor {
        /// Byte offset of the alias (`*name`)
        offset: usize,
        /// The referenced anchor name
        name: String,
    },

    /// An alias node (`*name`) was itself decorated with an anchor or tag
    /// (`&other *name` / `!!str *name`). Per the YAML 1.2 grammar an alias
    /// node carries no node properties of its own - real yq and PyYAML both
    /// reject this (#1374).
    PropertyOnAlias {
        /// Byte offset of the alias (`*name`)
        offset: usize,
        /// The referenced anchor name
        name: String,
    },

    /// Malformed tag syntax (e.g. an unterminated verbatim `!<...>` tag).
    ///
    /// A bare `!` alone is the YAML 1.2 non-specific tag and is valid, not an
    /// error - this variant is only for syntax the tag lexer cannot make
    /// sense of at all.
    InvalidTag {
        /// Byte offset of the `!`
        offset: usize,
        /// Reason for invalidity
        reason: &'static str,
    },

    /// Empty input.
    EmptyInput,

    /// Key without value in mapping.
    KeyWithoutValue {
        /// Byte offset where key starts
        offset: usize,
        /// Line number
        line: usize,
    },

    /// Unexpected end of input.
    UnexpectedEof {
        /// What was expected
        context: &'static str,
    },

    /// Nesting depth of flow collections / inline sequence items exceeded the cap.
    NestingTooDeep {
        /// Byte offset where the limit was exceeded
        offset: usize,
        /// The configured depth limit
        limit: usize,
    },

    /// Input exceeds the maximum indexable size (`u32::MAX` bytes).
    ///
    /// Text positions are stored as `u32` in the semi-index (#188), so larger
    /// inputs would silently truncate offsets instead of failing cleanly.
    InputTooLarge {
        /// Actual input length in bytes
        len: usize,
    },

    /// A line's indentation falls in the ambiguous gap between an open
    /// container's own indent and its immediate parent's indent, with no
    /// unambiguous interpretation for which container it belongs to (#900,
    /// #901, #5086). Real yq rejects the same inputs (`did not find expected key`
    /// / `did not find expected '-' indicator`) rather than guessing.
    InconsistentIndentation {
        /// Byte offset where the misindented line starts
        offset: usize,
        /// Line number
        line: usize,
    },

    /// Disallowed control character in yq mode (C0 bytes `0x00..=0x1F` other than
    /// TAB, LF, and CR, plus the Unicode non-characters `U+FFFE` and `U+FFFF`),
    /// matching go-yaml's `control characters are not allowed` check (#8804).
    ControlCharacter {
        /// Byte offset of the disallowed character in input
        offset: usize,
    },
}

impl fmt::Display for YamlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TabIndentation { line, offset } => {
                write!(
                    f,
                    "tab character used for indentation at line {line} (offset {offset})"
                )
            }
            Self::UnexpectedCharacter {
                offset,
                char,
                context,
            }
            | Self::CollectionOnMarkerLine {
                offset,
                char,
                context,
            } => {
                write!(
                    f,
                    "unexpected character '{char}' at offset {offset}: {context}"
                )
            }
            Self::FlowIndicatorOpensNode { offset, char } => {
                write!(
                    f,
                    "unexpected character '{char}' at offset {offset}: did not find expected node content"
                )
            }
            Self::DocumentStartBelowBlockScalar { offset, char } => {
                write!(
                    f,
                    "unexpected character '{char}' at offset {offset}: did not find expected <document start>"
                )
            }
            Self::UnclosedQuote {
                start_offset,
                quote_type,
            } => {
                write!(
                    f,
                    "unclosed {} quote starting at offset {}",
                    if *quote_type == '"' {
                        "double"
                    } else {
                        "single"
                    },
                    start_offset
                )
            }
            Self::InvalidUtf8 { offset } => {
                write!(f, "invalid UTF-8 sequence at offset {offset}")
            }
            Self::InvalidAnchorName { offset, reason } => {
                write!(f, "invalid anchor name at offset {offset}: {reason}")
            }
            Self::DuplicateAnchor { offset, name } => {
                write!(
                    f,
                    "duplicate anchor '{name}' at offset {offset} (previously defined)"
                )
            }
            Self::AliasCycle { offset, name } => {
                write!(
                    f,
                    "cyclic alias '{name}' at offset {offset} (anchor value contains itself)"
                )
            }
            Self::UnknownAnchor { offset, name } => {
                write!(f, "unknown anchor '{name}' referenced at offset {offset}")
            }
            Self::PropertyOnAlias { offset, name } => {
                write!(
                    f,
                    "alias '*{name}' at offset {offset} cannot carry an anchor or tag (an alias node has no node properties)"
                )
            }
            Self::InvalidTag { offset, reason } => {
                write!(f, "invalid tag at offset {offset}: {reason}")
            }
            Self::EmptyInput => {
                write!(f, "empty input")
            }
            Self::KeyWithoutValue { offset, line } => {
                write!(f, "key without value at line {line} (offset {offset})")
            }
            Self::UnexpectedEof { context } => {
                write!(f, "unexpected end of input: {context}")
            }
            Self::NestingTooDeep { offset, limit } => {
                write!(
                    f,
                    "nesting depth exceeds limit of {limit} at offset {offset}"
                )
            }
            Self::InputTooLarge { len } => {
                write!(
                    f,
                    "input too large: {len} bytes exceeds the u32::MAX-byte (4 GiB) indexing limit"
                )
            }
            Self::InconsistentIndentation { offset, line } => {
                write!(
                    f,
                    "inconsistent indentation at line {line} (offset {offset})"
                )
            }
            Self::ControlCharacter { offset } => {
                write!(f, "offset {offset}: control characters are not allowed")
            }
        }
    }
}

#[cfg(feature = "std")]
impl std::error::Error for YamlError {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_display() {
        let err = YamlError::TabIndentation {
            line: 3,
            offset: 20,
        };
        assert_eq!(
            err.to_string(),
            "tab character used for indentation at line 3 (offset 20)"
        );

        let err = YamlError::UnclosedQuote {
            start_offset: 10,
            quote_type: '"',
        };
        assert_eq!(
            err.to_string(),
            "unclosed double quote starting at offset 10"
        );
    }

    #[test]
    fn test_unclosed_single_quote_display() {
        // The non-double branch of UnclosedQuote reports "single".
        let err = YamlError::UnclosedQuote {
            start_offset: 7,
            quote_type: '\'',
        };
        assert_eq!(
            err.to_string(),
            "unclosed single quote starting at offset 7"
        );
    }

    #[test]
    fn test_unexpected_character_display() {
        let err = YamlError::UnexpectedCharacter {
            offset: 12,
            char: '@',
            context: "in mapping value",
        };
        assert_eq!(
            err.to_string(),
            "unexpected character '@' at offset 12: in mapping value"
        );
    }

    #[test]
    fn test_collection_on_marker_line_display_8681() {
        let err = YamlError::CollectionOnMarkerLine {
            offset: 6,
            char: 'a',
            context: "mapping values are not allowed in this context",
        };
        assert_eq!(
            err.to_string(),
            "unexpected character 'a' at offset 6: mapping values are not allowed in this context"
        );
    }

    #[test]
    fn test_flow_indicator_opens_node_display_8905() {
        let err = YamlError::FlowIndicatorOpensNode {
            offset: 3,
            char: ',',
        };
        assert_eq!(
            err.to_string(),
            "unexpected character ',' at offset 3: did not find expected node content"
        );
    }

    #[test]
    fn test_document_start_below_block_scalar_display_8239() {
        let err = YamlError::DocumentStartBelowBlockScalar {
            offset: 8,
            char: 'f',
        };
        assert_eq!(
            err.to_string(),
            "unexpected character 'f' at offset 8: did not find expected <document start>"
        );
    }

    #[test]
    fn test_invalid_utf8_display() {
        let err = YamlError::InvalidUtf8 { offset: 9 };
        assert_eq!(err.to_string(), "invalid UTF-8 sequence at offset 9");
    }

    #[test]
    fn test_invalid_anchor_name_display() {
        let err = YamlError::InvalidAnchorName {
            offset: 2,
            reason: "empty name",
        };
        assert_eq!(
            err.to_string(),
            "invalid anchor name at offset 2: empty name"
        );
    }

    #[test]
    fn test_duplicate_anchor_display() {
        let err = YamlError::DuplicateAnchor {
            offset: 15,
            name: "base".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "duplicate anchor 'base' at offset 15 (previously defined)"
        );
    }

    #[test]
    fn test_alias_cycle_display() {
        let err = YamlError::AliasCycle {
            offset: 20,
            name: "anchor".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "cyclic alias 'anchor' at offset 20 (anchor value contains itself)"
        );
    }

    #[test]
    fn test_property_on_alias_display() {
        let err = YamlError::PropertyOnAlias {
            offset: 11,
            name: "a0".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "alias '*a0' at offset 11 cannot carry an anchor or tag (an alias node has no node properties)"
        );
    }

    #[test]
    fn test_unknown_anchor_display() {
        let err = YamlError::UnknownAnchor {
            offset: 3,
            name: "nope".to_string(),
        };
        assert_eq!(
            err.to_string(),
            "unknown anchor 'nope' referenced at offset 3"
        );
    }

    #[test]
    fn test_invalid_tag_display() {
        let err = YamlError::InvalidTag {
            offset: 4,
            reason: "unterminated verbatim tag",
        };
        assert_eq!(
            err.to_string(),
            "invalid tag at offset 4: unterminated verbatim tag"
        );
    }

    #[test]
    fn test_empty_input_display() {
        assert_eq!(YamlError::EmptyInput.to_string(), "empty input");
    }

    #[test]
    fn test_key_without_value_display() {
        let err = YamlError::KeyWithoutValue { offset: 5, line: 2 };
        assert_eq!(err.to_string(), "key without value at line 2 (offset 5)");
    }

    #[test]
    fn test_unexpected_eof_display() {
        let err = YamlError::UnexpectedEof {
            context: "while parsing flow sequence",
        };
        assert_eq!(
            err.to_string(),
            "unexpected end of input: while parsing flow sequence"
        );
    }

    #[test]
    fn test_input_too_large_display() {
        let err = YamlError::InputTooLarge { len: 5_000_000_000 };
        assert_eq!(
            err.to_string(),
            "input too large: 5000000000 bytes exceeds the u32::MAX-byte (4 GiB) indexing limit"
        );
    }

    #[test]
    fn test_inconsistent_indentation_display() {
        let err = YamlError::InconsistentIndentation {
            offset: 17,
            line: 2,
        };
        assert_eq!(
            err.to_string(),
            "inconsistent indentation at line 2 (offset 17)"
        );
    }

    #[test]
    fn test_control_character_display_8804() {
        let err = YamlError::ControlCharacter { offset: 5 };
        assert_eq!(
            err.to_string(),
            "offset 5: control characters are not allowed"
        );
    }

    #[test]
    fn test_error_is_clone_and_eq() {
        // Exercises the derived Clone/PartialEq used throughout the parser.
        let err = YamlError::KeyWithoutValue { offset: 5, line: 2 };
        assert_eq!(err.clone(), err);
        assert_ne!(err, YamlError::EmptyInput);
    }
}
