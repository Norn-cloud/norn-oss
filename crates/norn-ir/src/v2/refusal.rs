use std::fmt;

use serde::Deserialize;

pub const SEEN_CHANGED: &str = "action.seen_changed";

pub const MAX_REFUSAL_MESSAGE_BYTES: usize = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RefusalMessageError {
    Blank,
    OuterWhitespace,
    TooLong {
        actual_bytes: usize,
        max_bytes: usize,
    },
    ForbiddenCharacter,
    InterpolationSyntax,
}

impl fmt::Display for RefusalMessageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Blank => f.write_str("refusal message must be non-empty plain text"),
            Self::OuterWhitespace => {
                f.write_str("refusal message must not have leading or trailing whitespace")
            }
            Self::TooLong {
                actual_bytes,
                max_bytes,
            } => write!(
                f,
                "refusal message is {actual_bytes} UTF-8 bytes; the limit is {max_bytes}"
            ),
            Self::ForbiddenCharacter => f.write_str(
                "refusal message must be single-line plain text without control or bidi characters",
            ),
            Self::InterpolationSyntax => {
                f.write_str("refusal message must be static plain text without brace interpolation")
            }
        }
    }
}

impl std::error::Error for RefusalMessageError {}

fn is_forbidden_char(ch: char) -> bool {
    ch.is_control()
        || matches!(
            ch,
            '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
        )
}

pub fn check_refusal_message(text: &str) -> Result<&str, RefusalMessageError> {
    if text.trim().is_empty() {
        return Err(RefusalMessageError::Blank);
    }
    if text.trim() != text {
        return Err(RefusalMessageError::OuterWhitespace);
    }
    if text.len() > MAX_REFUSAL_MESSAGE_BYTES {
        return Err(RefusalMessageError::TooLong {
            actual_bytes: text.len(),
            max_bytes: MAX_REFUSAL_MESSAGE_BYTES,
        });
    }
    if text.chars().any(is_forbidden_char) {
        return Err(RefusalMessageError::ForbiddenCharacter);
    }
    if text.contains(['{', '}']) {
        return Err(RefusalMessageError::InterpolationSyntax);
    }
    Ok(text)
}

#[must_use]
pub fn is_valid_refusal_message(text: &str) -> bool {
    check_refusal_message(text).is_ok()
}

pub fn deserialize_optional_refusal_message<'de, D>(
    deserializer: D,
) -> Result<Option<String>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let text = String::deserialize(deserializer)?;
    check_refusal_message(&text).map_err(serde::de::Error::custom)?;
    Ok(Some(text))
}

#[cfg(test)]
mod tests {
    use serde::Deserialize;

    use super::{
        MAX_REFUSAL_MESSAGE_BYTES, RefusalMessageError, check_refusal_message,
        deserialize_optional_refusal_message, is_valid_refusal_message,
    };

    #[derive(Debug, PartialEq, Eq, Deserialize)]
    struct Holder {
        #[serde(default, deserialize_with = "deserialize_optional_refusal_message")]
        message: Option<String>,
    }

    #[test]
    fn refusal_message_accepts_bounded_plain_human_text_and_rejects_malformed_inputs() {
        let exact = "a".repeat(MAX_REFUSAL_MESSAGE_BYTES);
        let too_long = "a".repeat(MAX_REFUSAL_MESSAGE_BYTES.saturating_add(1));
        assert_eq!(
            check_refusal_message("Available balance is too low."),
            Ok("Available balance is too low.")
        );
        assert_eq!(check_refusal_message(&exact), Ok(exact.as_str()));
        assert!(is_valid_refusal_message("残高が不足しています。"));
        assert_eq!(check_refusal_message(""), Err(RefusalMessageError::Blank));
        assert_eq!(
            check_refusal_message("   "),
            Err(RefusalMessageError::Blank)
        );
        assert_eq!(
            check_refusal_message(" padded"),
            Err(RefusalMessageError::OuterWhitespace)
        );
        assert_eq!(
            check_refusal_message("padded "),
            Err(RefusalMessageError::OuterWhitespace)
        );
        assert_eq!(
            check_refusal_message(&too_long),
            Err(RefusalMessageError::TooLong {
                actual_bytes: MAX_REFUSAL_MESSAGE_BYTES.saturating_add(1),
                max_bytes: MAX_REFUSAL_MESSAGE_BYTES,
            })
        );
        for bad in [
            "line1\nline2",
            "tab\there",
            "null\0byte",
            "bidi\u{202e}flip",
        ] {
            assert_eq!(
                check_refusal_message(bad),
                Err(RefusalMessageError::ForbiddenCharacter)
            );
        }
        for interpolated in ["need {amount}", "need ${amount}", "closing } brace"] {
            assert_eq!(
                check_refusal_message(interpolated),
                Err(RefusalMessageError::InterpolationSyntax)
            );
        }
    }

    #[test]
    fn optional_refusal_message_deserializer_fails_closed_on_malformed_values()
    -> Result<(), serde_json::Error> {
        let absent: Holder = serde_json::from_str("{}")?;
        assert_eq!(absent.message, None);
        let valid: Holder = serde_json::from_str(r#"{"message":"Order is already closed."}"#)?;
        assert_eq!(valid.message.as_deref(), Some("Order is already closed."));
        for raw in [
            r#"{"message":null}"#,
            r#"{"message":42}"#,
            r#"{"message":""}"#,
            r#"{"message":"  "}"#,
            r#"{"message":" hi "}"#,
            r#"{"message":"line1\nline2"}"#,
            r#"{"message":"hello {name}"}"#,
        ] {
            assert!(serde_json::from_str::<Holder>(raw).is_err(), "{raw}");
        }
        Ok(())
    }
}
