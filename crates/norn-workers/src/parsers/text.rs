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
    limit_input(bytes)?;
    let encoding_decoder = match encoding {
        TextEncoding::Detect => Some(detect(bytes)),
        TextEncoding::Utf8 => Some(UTF_8),
        TextEncoding::Windows1256 => Some(WINDOWS_1256),
        TextEncoding::Latin1 => None,
    };
    let (content, name, had_replacements) = encoding_decoder.map_or_else(
        || {
            (
                Cow::Owned(bytes.iter().copied().map(char::from).collect()),
                "ISO-8859-1",
                false,
            )
        },
        |decoder| {
            let (content, actual, replacements) = decoder.decode(bytes);
            (content, actual.name(), replacements)
        },
    );
    let mut losses = Vec::new();
    if encoding == TextEncoding::Detect && name != "UTF-8" && Encoding::for_bom(bytes).is_none() {
        losses.push(loss(LossKind::DetectedEncoding, "input", name));
    }
    if had_replacements {
        losses.push(loss(LossKind::EncodingReplacement, "input", name));
    }
    Ok(Parsed::new(
        bytes,
        Text {
            content: content.into_owned(),
            encoding: name.to_owned(),
        },
        losses,
    ))
}

/// Normalize Arabic-Indic and Eastern Arabic-Indic numerals.
#[must_use]
pub fn normalize_digits(input: &str) -> String {
    input
        .chars()
        .map(|ch| match ch {
            '٠'..='٩' => char::from_u32(u32::from(ch).saturating_sub(0x630)).unwrap_or(ch),
            '۰'..='۹' => char::from_u32(u32::from(ch).saturating_sub(0x6c0)).unwrap_or(ch),
            _ => ch,
        })
        .collect()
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
