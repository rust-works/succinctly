use super::*;

// =========================================================================
// Valid UTF-8 Tests
// =========================================================================

mod valid_utf8 {
    use super::*;

    #[test]
    fn empty_input() {
        assert!(validate_utf8(b"").is_ok());
    }

    #[test]
    fn ascii_single_byte() {
        // All ASCII characters (0x00-0x7F)
        for byte in 0x00..=0x7F {
            assert!(
                validate_utf8(&[byte]).is_ok(),
                "ASCII byte 0x{byte:02X} should be valid"
            );
        }
    }

    #[test]
    fn ascii_string() {
        assert!(validate_utf8(b"Hello, world!").is_ok());
        assert!(validate_utf8(b"The quick brown fox jumps over the lazy dog").is_ok());
    }

    #[test]
    fn ascii_with_control_chars() {
        assert!(validate_utf8(b"line1\nline2\ttab\rcarriage").is_ok());
        assert!(validate_utf8(b"\x00\x01\x02\x1F").is_ok()); // Control characters
    }

    #[test]
    fn two_byte_sequences() {
        // U+0080 (first 2-byte code point)
        assert!(validate_utf8(&[0xC2, 0x80]).is_ok());

        // U+00FF (Latin Small Letter Y with Diaeresis)
        assert!(validate_utf8(&[0xC3, 0xBF]).is_ok());

        // U+07FF (last 2-byte code point)
        assert!(validate_utf8(&[0xDF, 0xBF]).is_ok());

        // Common 2-byte characters
        assert!(validate_utf8("é".as_bytes()).is_ok()); // U+00E9
        assert!(validate_utf8("ñ".as_bytes()).is_ok()); // U+00F1
        assert!(validate_utf8("ü".as_bytes()).is_ok()); // U+00FC
        assert!(validate_utf8("©".as_bytes()).is_ok()); // U+00A9
        assert!(validate_utf8("®".as_bytes()).is_ok()); // U+00AE
    }

    #[test]
    fn three_byte_sequences() {
        // U+0800 (first 3-byte code point)
        assert!(validate_utf8(&[0xE0, 0xA0, 0x80]).is_ok());

        // U+FFFF (last valid 3-byte code point in BMP)
        assert!(validate_utf8(&[0xEF, 0xBF, 0xBF]).is_ok());

        // Japanese characters
        assert!(validate_utf8("日本語".as_bytes()).is_ok());
        assert!(validate_utf8("こんにちは".as_bytes()).is_ok());

        // Chinese characters
        assert!(validate_utf8("中文".as_bytes()).is_ok());
        assert!(validate_utf8("你好世界".as_bytes()).is_ok());

        // Korean characters
        assert!(validate_utf8("한국어".as_bytes()).is_ok());
        assert!(validate_utf8("안녕하세요".as_bytes()).is_ok());

        // Arabic
        assert!(validate_utf8("مرحبا".as_bytes()).is_ok());

        // Hebrew
        assert!(validate_utf8("שלום".as_bytes()).is_ok());

        // Thai
        assert!(validate_utf8("สวัสดี".as_bytes()).is_ok());

        // Currency symbols
        assert!(validate_utf8("€".as_bytes()).is_ok()); // U+20AC Euro
        assert!(validate_utf8("₹".as_bytes()).is_ok()); // U+20B9 Indian Rupee
        assert!(validate_utf8("₿".as_bytes()).is_ok()); // U+20BF Bitcoin
    }

    #[test]
    fn four_byte_sequences() {
        // U+10000 (first 4-byte code point)
        assert!(validate_utf8(&[0xF0, 0x90, 0x80, 0x80]).is_ok());

        // U+10FFFF (last valid code point)
        assert!(validate_utf8(&[0xF4, 0x8F, 0xBF, 0xBF]).is_ok());

        // Emoji
        assert!(validate_utf8("🎉".as_bytes()).is_ok()); // U+1F389 Party Popper
        assert!(validate_utf8("😀".as_bytes()).is_ok()); // U+1F600 Grinning Face
        assert!(validate_utf8("🚀".as_bytes()).is_ok()); // U+1F680 Rocket
        assert!(validate_utf8("🌍".as_bytes()).is_ok()); // U+1F30D Earth
        assert!(validate_utf8("💻".as_bytes()).is_ok()); // U+1F4BB Laptop
        assert!(validate_utf8("🔥".as_bytes()).is_ok()); // U+1F525 Fire

        // Mathematical symbols
        assert!(validate_utf8("𝕳".as_bytes()).is_ok()); // U+1D573 Mathematical Bold Fraktur H
        assert!(validate_utf8("𝔸".as_bytes()).is_ok()); // U+1D538 Mathematical Double-Struck A

        // Ancient scripts
        assert!(validate_utf8("𐀀".as_bytes()).is_ok()); // U+10000 Linear B Syllable B008 A

        // Music symbols
        assert!(validate_utf8("𝄞".as_bytes()).is_ok()); // U+1D11E Musical Symbol G Clef
    }

    #[test]
    fn mixed_sequences() {
        // Mix of all sequence lengths
        let mixed = "A é 日 🎉";
        assert!(validate_utf8(mixed.as_bytes()).is_ok());

        // Complex mixed text
        let complex = "Hello! 你好 مرحبا 🌍🚀 Ñoño café";
        assert!(validate_utf8(complex.as_bytes()).is_ok());
    }

    #[test]
    fn boundary_code_points() {
        // First code point of each length
        assert!(validate_utf8(&[0x00]).is_ok()); // U+0000
        assert!(validate_utf8(&[0xC2, 0x80]).is_ok()); // U+0080
        assert!(validate_utf8(&[0xE0, 0xA0, 0x80]).is_ok()); // U+0800
        assert!(validate_utf8(&[0xF0, 0x90, 0x80, 0x80]).is_ok()); // U+10000

        // Last code point of each length
        assert!(validate_utf8(&[0x7F]).is_ok()); // U+007F
        assert!(validate_utf8(&[0xDF, 0xBF]).is_ok()); // U+07FF
        assert!(validate_utf8(&[0xEF, 0xBF, 0xBF]).is_ok()); // U+FFFF
        assert!(validate_utf8(&[0xF4, 0x8F, 0xBF, 0xBF]).is_ok()); // U+10FFFF
    }

    #[test]
    fn non_characters() {
        // Unicode non-characters are technically valid UTF-8
        // U+FFFE and U+FFFF
        assert!(validate_utf8(&[0xEF, 0xBF, 0xBE]).is_ok()); // U+FFFE
        assert!(validate_utf8(&[0xEF, 0xBF, 0xBF]).is_ok()); // U+FFFF

        // BOM (Byte Order Mark)
        assert!(validate_utf8(&[0xEF, 0xBB, 0xBF]).is_ok()); // U+FEFF
    }

    #[test]
    fn long_valid_string() {
        // 1KB of mixed valid UTF-8
        let mut s = String::new();
        for i in 0..100 {
            s.push_str(&format!("Line {i}: Hello 世界 🎉\n"));
        }
        assert!(validate_utf8(s.as_bytes()).is_ok());
    }
}

// =========================================================================
// Invalid Lead Byte Tests
// =========================================================================

mod invalid_lead_byte {
    use super::*;

    #[test]
    fn continuation_byte_as_lead() {
        // Continuation bytes (0x80-0xBF) cannot start a sequence
        for byte in 0x80..=0xBF {
            let result = validate_utf8(&[byte]);
            assert!(
                result.is_err(),
                "Byte 0x{byte:02X} should be invalid as lead"
            );
            let err = result.unwrap_err();
            assert_eq!(err.kind, Utf8ErrorKind::InvalidLeadByte);
            assert_eq!(err.offset, 0);
        }
    }

    #[test]
    fn continuation_byte_after_valid() {
        // Valid ASCII followed by bare continuation byte
        let input = [b'A', 0x80];
        let result = validate_utf8(&input);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::InvalidLeadByte);
        assert_eq!(err.offset, 1);
    }

    #[test]
    fn f8_ff_lead_bytes() {
        // 0xF8-0xFF are always invalid lead bytes
        for byte in 0xF8..=0xFF {
            let result = validate_utf8(&[byte]);
            assert!(
                result.is_err(),
                "Byte 0x{byte:02X} should be invalid as lead"
            );
            let err = result.unwrap_err();
            assert_eq!(err.kind, Utf8ErrorKind::InvalidLeadByte);
        }
    }

    #[test]
    fn fe_ff_bytes() {
        // 0xFE and 0xFF are never valid in UTF-8
        assert!(validate_utf8(&[0xFE]).is_err());
        assert!(validate_utf8(&[0xFF]).is_err());
        assert!(validate_utf8(&[0xFE, 0xFE, 0xFF, 0xFF]).is_err());
    }
}

// =========================================================================
// Invalid Continuation Byte Tests
// =========================================================================

mod invalid_continuation {
    use super::*;

    #[test]
    fn missing_continuation_2byte() {
        // 2-byte lead followed by ASCII instead of continuation
        let result = validate_utf8(&[0xC2, b'A']);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::InvalidContinuationByte);
        assert_eq!(err.offset, 1);
    }

    #[test]
    fn missing_continuation_3byte_first() {
        // 3-byte lead followed by ASCII
        let result = validate_utf8(&[0xE0, b'A', 0x80]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::InvalidContinuationByte);
        assert_eq!(err.offset, 1);
    }

    #[test]
    fn missing_continuation_3byte_second() {
        // 3-byte sequence with second continuation wrong
        let result = validate_utf8(&[0xE0, 0xA0, b'A']);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::InvalidContinuationByte);
        assert_eq!(err.offset, 2);
    }

    #[test]
    fn missing_continuation_4byte() {
        // 4-byte sequence with various wrong continuations
        // Wrong first continuation
        let result = validate_utf8(&[0xF0, b'A', 0x80, 0x80]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().offset, 1);

        // Wrong second continuation
        let result = validate_utf8(&[0xF0, 0x90, b'A', 0x80]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().offset, 2);

        // Wrong third continuation
        let result = validate_utf8(&[0xF0, 0x90, 0x80, b'A']);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().offset, 3);
    }

    #[test]
    fn continuation_is_another_lead() {
        // 2-byte lead followed by another lead byte
        let result = validate_utf8(&[0xC2, 0xC2]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::InvalidContinuationByte);
    }

    #[test]
    fn continuation_is_high_byte() {
        // Continuation position has 0xF0+ byte
        let result = validate_utf8(&[0xC2, 0xF0]);
        assert!(result.is_err());
        assert_eq!(
            result.unwrap_err().kind,
            Utf8ErrorKind::InvalidContinuationByte
        );
    }
}

// =========================================================================
// Overlong Encoding Tests
// =========================================================================

mod overlong_encoding {
    use super::*;

    #[test]
    fn overlong_2byte_null() {
        // NUL (U+0000) encoded as 2 bytes: C0 80
        let result = validate_utf8(&[0xC0, 0x80]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::OverlongEncoding);
    }

    #[test]
    fn overlong_2byte_ascii() {
        // ASCII 'A' (U+0041) encoded as 2 bytes: C1 81
        let result = validate_utf8(&[0xC1, 0x81]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::OverlongEncoding);
    }

    #[test]
    fn overlong_2byte_all_c0_c1() {
        // C0 and C1 lead bytes always indicate overlong encoding
        for lead in [0xC0, 0xC1] {
            for cont in 0x80..=0xBF {
                let result = validate_utf8(&[lead, cont]);
                assert!(
                    result.is_err(),
                    "0x{lead:02X} 0x{cont:02X} should be overlong"
                );
                assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OverlongEncoding);
            }
        }
    }

    #[test]
    fn overlong_3byte_null() {
        // NUL (U+0000) encoded as 3 bytes: E0 80 80
        let result = validate_utf8(&[0xE0, 0x80, 0x80]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::OverlongEncoding);
    }

    #[test]
    fn overlong_3byte_2byte_char() {
        // U+007F encoded as 3 bytes: E0 81 BF
        let result = validate_utf8(&[0xE0, 0x81, 0xBF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OverlongEncoding);

        // U+07FF encoded as 3 bytes: E0 9F BF (should be DF BF)
        let result = validate_utf8(&[0xE0, 0x9F, 0xBF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OverlongEncoding);
    }

    #[test]
    fn overlong_4byte_null() {
        // NUL (U+0000) encoded as 4 bytes: F0 80 80 80
        let result = validate_utf8(&[0xF0, 0x80, 0x80, 0x80]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OverlongEncoding);
    }

    #[test]
    fn overlong_4byte_3byte_char() {
        // U+FFFF encoded as 4 bytes: F0 8F BF BF (should be EF BF BF)
        let result = validate_utf8(&[0xF0, 0x8F, 0xBF, 0xBF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OverlongEncoding);
    }

    #[test]
    fn security_overlong_slash() {
        // Security test: overlong encoding of '/' (U+002F)
        // Attackers might use this to bypass path traversal filters

        // 2-byte: C0 AF
        let result = validate_utf8(&[0xC0, 0xAF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OverlongEncoding);

        // 3-byte: E0 80 AF
        let result = validate_utf8(&[0xE0, 0x80, 0xAF]);
        assert!(result.is_err());

        // 4-byte: F0 80 80 AF
        let result = validate_utf8(&[0xF0, 0x80, 0x80, 0xAF]);
        assert!(result.is_err());
    }
}

// =========================================================================
// Surrogate Code Point Tests
// =========================================================================

mod surrogate_codepoints {
    use super::*;

    #[test]
    fn high_surrogate_start() {
        // U+D800 (first high surrogate): ED A0 80
        let result = validate_utf8(&[0xED, 0xA0, 0x80]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::SurrogateCodepoint);
    }

    #[test]
    fn high_surrogate_end() {
        // U+DBFF (last high surrogate): ED AF BF
        let result = validate_utf8(&[0xED, 0xAF, 0xBF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::SurrogateCodepoint);
    }

    #[test]
    fn low_surrogate_start() {
        // U+DC00 (first low surrogate): ED B0 80
        let result = validate_utf8(&[0xED, 0xB0, 0x80]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::SurrogateCodepoint);
    }

    #[test]
    fn low_surrogate_end() {
        // U+DFFF (last low surrogate): ED BF BF
        let result = validate_utf8(&[0xED, 0xBF, 0xBF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::SurrogateCodepoint);
    }

    #[test]
    fn all_surrogates() {
        // Test a sample of surrogate code points
        let surrogates = [
            0xD800, 0xD801, 0xDB00, 0xDBFF, 0xDC00, 0xDC01, 0xDF00, 0xDFFF,
        ];
        for cp in surrogates {
            // Encode surrogate manually
            let bytes = [
                0xE0 | ((cp >> 12) as u8),
                0x80 | (((cp >> 6) & 0x3F) as u8),
                0x80 | ((cp & 0x3F) as u8),
            ];
            let result = validate_utf8(&bytes);
            assert!(result.is_err(), "U+{cp:04X} should be invalid surrogate");
            assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::SurrogateCodepoint);
        }
    }

    #[test]
    fn surrogate_in_middle_of_valid() {
        // Valid text followed by surrogate
        let mut input = Vec::from(b"Hello ");
        input.extend_from_slice(&[0xED, 0xA0, 0x80]); // U+D800
        input.extend_from_slice(b" world");

        let result = validate_utf8(&input);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::SurrogateCodepoint);
        assert_eq!(err.offset, 6);
    }

    #[test]
    fn non_surrogate_ed_valid() {
        // U+D7FF (just below surrogates): ED 9F BF
        assert!(validate_utf8(&[0xED, 0x9F, 0xBF]).is_ok());

        // U+E000 (just above surrogates): EE 80 80
        assert!(validate_utf8(&[0xEE, 0x80, 0x80]).is_ok());
    }
}

// =========================================================================
// Out of Range Code Point Tests
// =========================================================================

mod out_of_range {
    use super::*;

    #[test]
    fn just_above_max() {
        // U+110000 (first invalid): F4 90 80 80
        let result = validate_utf8(&[0xF4, 0x90, 0x80, 0x80]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::OutOfRangeCodepoint);
    }

    #[test]
    fn max_valid() {
        // U+10FFFF (last valid): F4 8F BF BF
        assert!(validate_utf8(&[0xF4, 0x8F, 0xBF, 0xBF]).is_ok());
    }

    #[test]
    fn very_high_codepoints() {
        // Various out-of-range code points
        // U+1FFFFF: F7 BF BF BF
        let result = validate_utf8(&[0xF7, 0xBF, 0xBF, 0xBF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OutOfRangeCodepoint);

        // U+13FFFF: F4 BF BF BF
        let result = validate_utf8(&[0xF4, 0xBF, 0xBF, 0xBF]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::OutOfRangeCodepoint);
    }
}

// =========================================================================
// Truncated Sequence Tests
// =========================================================================

mod truncated_sequences {
    use super::*;

    #[test]
    fn truncated_2byte() {
        // 2-byte lead with no continuation
        let result = validate_utf8(&[0xC2]);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::TruncatedSequence);
        assert_eq!(err.offset, 0);
    }

    #[test]
    fn truncated_3byte_1() {
        // 3-byte lead with no continuations
        let result = validate_utf8(&[0xE0]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::TruncatedSequence);
    }

    #[test]
    fn truncated_3byte_2() {
        // 3-byte lead with only 1 continuation
        let result = validate_utf8(&[0xE0, 0xA0]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::TruncatedSequence);
    }

    #[test]
    fn truncated_4byte_1() {
        // 4-byte lead with no continuations
        let result = validate_utf8(&[0xF0]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::TruncatedSequence);
    }

    #[test]
    fn truncated_4byte_2() {
        // 4-byte lead with only 1 continuation
        let result = validate_utf8(&[0xF0, 0x90]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::TruncatedSequence);
    }

    #[test]
    fn truncated_4byte_3() {
        // 4-byte lead with only 2 continuations
        let result = validate_utf8(&[0xF0, 0x90, 0x80]);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::TruncatedSequence);
    }

    #[test]
    fn truncated_after_valid() {
        // Valid text followed by truncated sequence
        let mut input = Vec::from(b"Hello ");
        input.push(0xC2); // Truncated 2-byte sequence

        let result = validate_utf8(&input);
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.kind, Utf8ErrorKind::TruncatedSequence);
        assert_eq!(err.offset, 6);
    }
}

// =========================================================================
// Error Position Tests
// =========================================================================

mod error_positions {
    use super::*;

    #[test]
    fn line_and_column_first_byte() {
        let result = validate_utf8(&[0x80]);
        let err = result.unwrap_err();
        assert_eq!(err.offset, 0);
        assert_eq!(err.line, 1);
        assert_eq!(err.column, 1);
    }

    #[test]
    fn line_and_column_after_ascii() {
        let input = b"Hello\x80";
        let result = validate_utf8(input);
        let err = result.unwrap_err();
        assert_eq!(err.offset, 5);
        assert_eq!(err.line, 1);
        assert_eq!(err.column, 6);
    }

    #[test]
    fn line_and_column_second_line() {
        let input = b"Hello\nWorld\x80";
        let result = validate_utf8(input);
        let err = result.unwrap_err();
        assert_eq!(err.offset, 11);
        assert_eq!(err.line, 2);
        assert_eq!(err.column, 6);
    }

    #[test]
    fn line_and_column_third_line() {
        let input = b"Line 1\nLine 2\nLine \x80 3";
        let result = validate_utf8(input);
        let err = result.unwrap_err();
        assert_eq!(err.offset, 19);
        assert_eq!(err.line, 3);
        assert_eq!(err.column, 6);
    }

    #[test]
    fn line_and_column_after_multibyte() {
        // "日本" followed by invalid byte
        let mut input = "日本".as_bytes().to_vec();
        input.push(0x80);
        let result = validate_utf8(&input);
        let err = result.unwrap_err();
        assert_eq!(err.offset, 6); // After 6 bytes (2 × 3-byte chars)
        assert_eq!(err.line, 1);
        assert_eq!(err.column, 7);
    }

    #[test]
    fn line_after_crlf() {
        let input = b"Line 1\r\nLine 2\x80";
        let result = validate_utf8(input);
        let err = result.unwrap_err();
        // Line should be 2 (after \n)
        assert_eq!(err.line, 2);
    }

    #[test]
    fn multiple_newlines() {
        let input = b"\n\n\n\n\x80";
        let result = validate_utf8(input);
        let err = result.unwrap_err();
        assert_eq!(err.offset, 4);
        assert_eq!(err.line, 5);
        assert_eq!(err.column, 1);
    }
}

// =========================================================================
// Decode/Encode Tests
// =========================================================================

mod decode_encode {
    use super::*;

    #[test]
    fn decode_ascii() {
        assert_eq!(decode_code_point(b"A"), Some((0x41, 1)));
        assert_eq!(decode_code_point(b"\x00"), Some((0x00, 1)));
        assert_eq!(decode_code_point(b"\x7F"), Some((0x7F, 1)));
    }

    #[test]
    fn decode_2byte() {
        assert_eq!(decode_code_point(&[0xC2, 0x80]), Some((0x80, 2)));
        assert_eq!(decode_code_point(&[0xDF, 0xBF]), Some((0x7FF, 2)));
        assert_eq!(decode_code_point("é".as_bytes()), Some((0xE9, 2)));
    }

    #[test]
    fn decode_3byte() {
        assert_eq!(decode_code_point(&[0xE0, 0xA0, 0x80]), Some((0x800, 3)));
        assert_eq!(decode_code_point("日".as_bytes()), Some((0x65E5, 3)));
        assert_eq!(decode_code_point("€".as_bytes()), Some((0x20AC, 3)));
    }

    #[test]
    fn decode_4byte() {
        assert_eq!(
            decode_code_point(&[0xF0, 0x90, 0x80, 0x80]),
            Some((0x10000, 4))
        );
        assert_eq!(decode_code_point("🎉".as_bytes()), Some((0x1F389, 4)));
    }

    #[test]
    fn decode_invalid() {
        assert_eq!(decode_code_point(b""), None);
        assert_eq!(decode_code_point(&[0x80]), None); // Bare continuation
        assert_eq!(decode_code_point(&[0xC2]), None); // Truncated
        assert_eq!(decode_code_point(&[0xC2, 0x00]), None); // Invalid continuation
    }

    #[test]
    fn encode_ascii() {
        let (bytes, len) = encode_code_point(0x41).unwrap();
        assert_eq!(&bytes[..len], b"A");

        let (bytes, len) = encode_code_point(0x00).unwrap();
        assert_eq!(&bytes[..len], b"\x00");
    }

    #[test]
    fn encode_2byte() {
        let (bytes, len) = encode_code_point(0x80).unwrap();
        assert_eq!(&bytes[..len], &[0xC2, 0x80]);

        let (bytes, len) = encode_code_point(0xE9).unwrap(); // é
        assert_eq!(&bytes[..len], "é".as_bytes());
    }

    #[test]
    fn encode_3byte() {
        let (bytes, len) = encode_code_point(0x800).unwrap();
        assert_eq!(&bytes[..len], &[0xE0, 0xA0, 0x80]);

        let (bytes, len) = encode_code_point(0x65E5).unwrap(); // 日
        assert_eq!(&bytes[..len], "日".as_bytes());
    }

    #[test]
    fn encode_4byte() {
        let (bytes, len) = encode_code_point(0x10000).unwrap();
        assert_eq!(&bytes[..len], &[0xF0, 0x90, 0x80, 0x80]);

        let (bytes, len) = encode_code_point(0x1F389).unwrap(); // 🎉
        assert_eq!(&bytes[..len], "🎉".as_bytes());
    }

    #[test]
    fn encode_invalid() {
        // Surrogate
        assert!(encode_code_point(0xD800).is_none());
        assert!(encode_code_point(0xDFFF).is_none());

        // Out of range
        assert!(encode_code_point(0x110000).is_none());
        assert!(encode_code_point(0xFFFFFFFF).is_none());
    }

    #[test]
    fn roundtrip() {
        // Test roundtrip encoding/decoding
        let test_points = [
            0x00, 0x41, 0x7F, // ASCII
            0x80, 0xFF, 0x7FF, // 2-byte
            0x800, 0x65E5, 0xFFFF, // 3-byte
            0x10000, 0x1F389, 0x10FFFF, // 4-byte
        ];

        for cp in test_points {
            let (encoded, len) = encode_code_point(cp).unwrap();
            let (decoded, decoded_len) = decode_code_point(&encoded[..len]).unwrap();
            assert_eq!(cp, decoded);
            assert_eq!(len, decoded_len);
        }
    }
}

// =========================================================================
// Sequence Length Tests
// =========================================================================

mod sequence_length_tests {
    use super::*;

    #[test]
    fn ascii_length() {
        for byte in 0x00..=0x7F {
            assert_eq!(sequence_length(byte), 1);
        }
    }

    #[test]
    fn continuation_length() {
        for byte in 0x80..=0xBF {
            assert_eq!(sequence_length(byte), 0); // Invalid as lead
        }
    }

    #[test]
    fn two_byte_length() {
        for byte in 0xC0..=0xDF {
            assert_eq!(sequence_length(byte), 2);
        }
    }

    #[test]
    fn three_byte_length() {
        for byte in 0xE0..=0xEF {
            assert_eq!(sequence_length(byte), 3);
        }
    }

    #[test]
    fn four_byte_length() {
        for byte in 0xF0..=0xF7 {
            assert_eq!(sequence_length(byte), 4);
        }
    }

    #[test]
    fn invalid_lead_length() {
        for byte in 0xF8..=0xFF {
            assert_eq!(sequence_length(byte), 0);
        }
    }
}

// =========================================================================
// Edge Cases and Stress Tests
// =========================================================================

mod edge_cases {
    use super::*;

    #[test]
    fn all_same_continuation() {
        // Many continuation bytes in a row
        let input = vec![0x80; 100];
        let result = validate_utf8(&input);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().kind, Utf8ErrorKind::InvalidLeadByte);
    }

    #[test]
    fn alternating_valid_invalid() {
        // Valid character followed by invalid, repeated
        let mut input = vec![b'A'; 10];
        input.push(0x80); // First invalid

        let result = validate_utf8(&input);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().offset, 10);
    }

    #[test]
    fn many_emoji() {
        // Many 4-byte sequences
        let emoji = "🎉🚀🌍💻🔥";
        let repeated: String = emoji.repeat(100);
        assert!(validate_utf8(repeated.as_bytes()).is_ok());
    }

    #[test]
    fn mixed_newline_styles() {
        let input = "Line 1\nLine 2\r\nLine 3\rLine 4";
        assert!(validate_utf8(input.as_bytes()).is_ok());
    }

    #[test]
    fn null_bytes() {
        // Null bytes are valid ASCII
        assert!(validate_utf8(&[0x00, 0x00, 0x00]).is_ok());
        assert!(validate_utf8(b"Hello\x00World").is_ok());
    }

    #[test]
    fn only_newlines() {
        assert!(validate_utf8(b"\n\n\n\n\n").is_ok());
        assert!(validate_utf8(b"\r\n\r\n\r\n").is_ok());
    }

    #[test]
    fn long_lines() {
        // Very long line without newlines
        let long_line = "A".repeat(10000);
        assert!(validate_utf8(long_line.as_bytes()).is_ok());
    }

    #[test]
    fn invalid_at_various_offsets() {
        // Test invalid byte at different positions
        for offset in [0, 1, 7, 15, 31, 63, 64, 65, 100, 127, 128, 255, 256] {
            let mut input = vec![b'A'; offset + 1];
            input[offset] = 0x80;

            let result = validate_utf8(&input);
            assert!(result.is_err());
            assert_eq!(result.unwrap_err().offset, offset);
        }
    }

    #[test]
    fn boundary_64_bytes() {
        // Test around 64-byte boundary (common SIMD width)
        let mut input = vec![b'A'; 64];
        assert!(validate_utf8(&input).is_ok());

        input.push(0x80);
        let result = validate_utf8(&input);
        assert!(result.is_err());
        assert_eq!(result.unwrap_err().offset, 64);
    }

    #[test]
    fn boundary_chunk_crossing() {
        // Multi-byte sequence crossing 64-byte boundary
        let mut input = vec![b'A'; 63];
        // Add a 3-byte character that crosses boundary
        input.extend_from_slice("日".as_bytes());
        assert!(validate_utf8(&input).is_ok());
    }
}

// =========================================================================
// Comparison with std::str
// =========================================================================

mod std_comparison {
    use super::*;

    #[test]
    fn agree_on_valid_strings() {
        let test_cases = [
            "",
            "Hello, world!",
            "日本語",
            "🎉🚀🌍",
            "Mixed: café 日本 🎉",
            "\n\t\r",
            "\x00\x01\x02",
        ];

        for s in test_cases {
            let our_result = validate_utf8(s.as_bytes());
            assert!(our_result.is_ok(), "Should agree {s} is valid");
        }
    }

    #[test]
    fn agree_on_invalid_bytes() {
        let test_cases: &[&[u8]] = &[
            &[0x80],                   // Bare continuation
            &[0xC2],                   // Truncated 2-byte
            &[0xE0, 0x80],             // Truncated 3-byte
            &[0xC0, 0x80],             // Overlong
            &[0xED, 0xA0, 0x80],       // Surrogate
            &[0xF4, 0x90, 0x80, 0x80], // Out of range
        ];

        for bytes in test_cases {
            let our_result = validate_utf8(bytes);
            let std_result = core::str::from_utf8(bytes);

            assert!(
                our_result.is_err() && std_result.is_err(),
                "Should agree {bytes:?} is invalid"
            );
        }
    }
}

// =========================================================================
// Error formatting and code-point decoding
// =========================================================================

mod error_formatting {
    use super::*;

    #[test]
    fn error_kind_display_covers_all_variants() {
        let cases = [
            (Utf8ErrorKind::InvalidLeadByte, "invalid UTF-8 lead byte"),
            (
                Utf8ErrorKind::InvalidContinuationByte,
                "invalid UTF-8 continuation byte",
            ),
            (Utf8ErrorKind::OverlongEncoding, "overlong UTF-8 encoding"),
            (
                Utf8ErrorKind::SurrogateCodepoint,
                "surrogate code point in UTF-8",
            ),
            (
                Utf8ErrorKind::OutOfRangeCodepoint,
                "code point above U+10FFFF",
            ),
            (Utf8ErrorKind::TruncatedSequence, "truncated UTF-8 sequence"),
        ];
        for (kind, expected) in cases {
            assert_eq!(alloc::format!("{kind}"), expected);
        }
    }

    #[test]
    fn error_display_includes_position_and_kind() {
        let err = Utf8Error {
            offset: 5,
            line: 2,
            column: 3,
            kind: Utf8ErrorKind::InvalidLeadByte,
        };
        let text = alloc::format!("{err}");
        assert!(text.contains("invalid UTF-8 lead byte"), "{text}");
        assert!(text.contains("byte 5"), "{text}");
        assert!(text.contains("line 2"), "{text}");
        assert!(text.contains("column 3"), "{text}");
    }

    #[test]
    fn format_byte_distinguishes_graphic_and_non_graphic() {
        assert_eq!(format_byte(b'A'), "0x41 ('A')");
        assert_eq!(format_byte(b' '), "0x20 (' ')");
        // Non-graphic bytes render as bare hex.
        assert_eq!(format_byte(0x00), "0x00");
        assert_eq!(format_byte(0x80), "0x80");
        assert_eq!(format_byte(0x0A), "0x0A");
    }
}

mod decode_code_point_tests {
    use super::*;

    #[test]
    fn decodes_all_sequence_lengths() {
        assert_eq!(decode_code_point(b"A"), Some((0x41, 1)));
        assert_eq!(decode_code_point("\u{00E9}".as_bytes()), Some((0x00E9, 2)));
        assert_eq!(decode_code_point("\u{20AC}".as_bytes()), Some((0x20AC, 3)));
        assert_eq!(
            decode_code_point("\u{1F389}".as_bytes()),
            Some((0x1F389, 4))
        );
    }

    #[test]
    fn rejects_empty_and_truncated() {
        assert_eq!(decode_code_point(b""), None);
        // 3-byte lead with only one following byte -> too short.
        assert_eq!(decode_code_point(&[0xE2, 0x82]), None);
    }

    #[test]
    fn rejects_bad_continuation_bytes() {
        // 2-byte lead, non-continuation second byte.
        assert_eq!(decode_code_point(&[0xC3, 0x28]), None);
        // 3-byte lead, bad first / second continuation byte.
        assert_eq!(decode_code_point(&[0xE2, 0x28, 0xA1]), None);
        assert_eq!(decode_code_point(&[0xE2, 0x82, 0x28]), None);
        // 4-byte lead, bad continuation bytes in each position.
        assert_eq!(decode_code_point(&[0xF0, 0x28, 0x8C, 0xBC]), None);
        assert_eq!(decode_code_point(&[0xF0, 0x9F, 0x28, 0x8C]), None);
        assert_eq!(decode_code_point(&[0xF0, 0x9F, 0x8E, 0x28]), None);
    }

    #[test]
    fn rejects_invalid_lead_byte() {
        // 0x80 is a continuation byte, never a lead -> sequence_length 0.
        assert_eq!(decode_code_point(&[0x80]), None);
    }

    /// #1423: an overlong encoding decodes "successfully" to its would-be
    /// code point unless explicitly rejected -- same shapes as
    /// `overlong_encoding`'s `validate_utf8` tests above, checked here
    /// against `decode_code_point` specifically.
    #[test]
    fn rejects_overlong_encodings() {
        // NUL (U+0000) as an overlong 2-byte sequence: C0 80.
        assert_eq!(decode_code_point(&[0xC0, 0x80]), None);
        // DEL (U+007F) as an overlong 2-byte sequence: C1 BF -- the
        // issue's own repro, the highest code point still representable
        // (and thus still tempting to "successfully" decode) in 2 bytes.
        assert_eq!(decode_code_point(&[0xC1, 0xBF]), None);
        // NUL as an overlong 3-byte sequence: E0 80 80.
        assert_eq!(decode_code_point(&[0xE0, 0x80, 0x80]), None);
        // U+07FF (highest 2-byte-representable code point) spelled as an
        // overlong 3-byte sequence: E0 9F BF.
        assert_eq!(decode_code_point(&[0xE0, 0x9F, 0xBF]), None);
        // NUL as an overlong 4-byte sequence: F0 80 80 80.
        assert_eq!(decode_code_point(&[0xF0, 0x80, 0x80, 0x80]), None);
        // U+FFFF (highest 3-byte-representable code point) spelled as an
        // overlong 4-byte sequence: F0 8F BF BF.
        assert_eq!(decode_code_point(&[0xF0, 0x8F, 0xBF, 0xBF]), None);
    }

    /// #1423: a structurally well-formed 3-byte sequence that decodes
    /// into the surrogate range must still be rejected -- surrogates are
    /// reserved for UTF-16 and are never valid standalone UTF-8, even
    /// though `char::from_u32` alone would already catch this one step
    /// later (defense in depth, not a redundant check: this function's
    /// own contract is "reject invalid UTF-8," and a surrogate sequence
    /// is invalid UTF-8 regardless of what the caller does with the
    /// numeric result).
    #[test]
    fn rejects_surrogate_code_points() {
        // U+D800: first high surrogate, ED A0 80 -- the issue's own repro.
        assert_eq!(decode_code_point(&[0xED, 0xA0, 0x80]), None);
        // U+DBFF: last high surrogate.
        assert_eq!(decode_code_point(&[0xED, 0xAF, 0xBF]), None);
        // U+DC00: first low surrogate.
        assert_eq!(decode_code_point(&[0xED, 0xB0, 0x80]), None);
        // U+DFFF: last low surrogate.
        assert_eq!(decode_code_point(&[0xED, 0xBF, 0xBF]), None);
        // U+D7FF and U+E000 (just outside the surrogate range on each
        // side) must still decode successfully -- the check is a closed
        // range, not an off-by-one over- or under-reach.
        assert_eq!(decode_code_point(&[0xED, 0x9F, 0xBF]), Some((0xD7FF, 3)));
        assert_eq!(decode_code_point(&[0xEE, 0x80, 0x80]), Some((0xE000, 3)));
    }

    /// #1423: a 4-byte sequence can structurally encode past Unicode's
    /// own maximum code point (U+10FFFF); this crate's `validate_utf8`
    /// already rejects that shape (`Utf8ErrorKind::OutOfRangeCodepoint`)
    /// and `decode_code_point` should agree rather than silently
    /// decoding a value no real Unicode string could ever contain.
    #[test]
    fn rejects_out_of_range_code_point() {
        // U+10FFFF (the real maximum) still decodes.
        assert_eq!(
            decode_code_point(&[0xF4, 0x8F, 0xBF, 0xBF]),
            Some((0x10FFFF, 4))
        );
        // U+110000 (one past the maximum) must not.
        assert_eq!(decode_code_point(&[0xF4, 0x90, 0x80, 0x80]), None);
    }
}
