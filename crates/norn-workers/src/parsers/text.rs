use std::borrow::Cow;

use chardetng::{EncodingDetector, Iso2022JpDetection, Utf8Detection};
use encoding_rs::{Encoding, UTF_8, WINDOWS_1256};
use serde::{Deserialize, Serialize};

use crate::{LossKind, Parsed, Result, limit_input, loss};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TextEncoding {
    Detect,
    Utf8,
    Windows1256,
    Latin1,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Text {
    pub content: String,
    pub encoding: String,
}

/// Decode text, preserving the original byte digest. Explicit Latin-1 maps
/// every byte to the same Unicode code point, including C1 control bytes.
pub fn parse(bytes: &[u8], encoding: TextEncoding) -> Result<Parsed<Text>> {
    let (content, name, losses) = decode_borrowing(bytes, encoding)?;
    Ok(Parsed::new(
        bytes,
        Text {
            content: content.into_owned(),
            encoding: name.to_owned(),
        },
        losses,
    ))
}

pub(crate) fn decode_borrowing(
    bytes: &[u8],
    encoding: TextEncoding,
) -> Result<(Cow<'_, str>, &'static str, Vec<crate::Loss>)> {
    limit_input(bytes)?;
    let (content, name, had_replacements) = match encoding {
        TextEncoding::Latin1 => (
            Cow::Owned(bytes.iter().copied().map(char::from).collect()),
            "ISO-8859-1",
            false,
        ),
        TextEncoding::Detect | TextEncoding::Utf8 | TextEncoding::Windows1256 => {
            let decoder = match encoding {
                TextEncoding::Detect => detect(bytes),
                TextEncoding::Windows1256 => WINDOWS_1256,
                TextEncoding::Utf8 | TextEncoding::Latin1 => UTF_8,
            };
            let (content, actual, replacements) = decoder.decode(bytes);
            (content, actual.name(), replacements)
        }
    };
    let mut losses = Vec::new();
    if encoding == TextEncoding::Detect && name != "UTF-8" && Encoding::for_bom(bytes).is_none() {
        losses.push(loss(LossKind::DetectedEncoding, "input", name));
    }
    if had_replacements {
        losses.push(loss(LossKind::EncodingReplacement, "input", name));
    }
    Ok((content, name, losses))
}

/// Normalize Arabic-Indic and Eastern Arabic-Indic numerals.
#[must_use]
pub fn normalize_digits(input: &str) -> String {
    normalize_digits_cow(input).into_owned()
}

pub(crate) fn normalize_digits_cow(input: &str) -> Cow<'_, str> {
    if input.is_ascii() || !input.chars().any(|ch| matches!(ch, '٠'..='٩' | '۰'..='۹')) {
        return Cow::Borrowed(input);
    }
    Cow::Owned(
        input
            .chars()
            .map(|ch| match ch {
                '٠'..='٩' => char::from_u32(u32::from(ch).saturating_sub(0x630)).unwrap_or(ch),
                '۰'..='۹' => char::from_u32(u32::from(ch).saturating_sub(0x6c0)).unwrap_or(ch),
                _ => ch,
            })
            .collect(),
    )
}

fn detect(bytes: &[u8]) -> &'static Encoding {
    if let Some((encoding, _)) = Encoding::for_bom(bytes) {
        return encoding;
    }
    if std::str::from_utf8(bytes).is_ok() {
        return UTF_8;
    }
    let mut detector = EncodingDetector::new(Iso2022JpDetection::Deny);
    detector.feed(bytes, true);
    detector.guess(None, Utf8Detection::Allow)
}
