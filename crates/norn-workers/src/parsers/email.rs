use std::borrow::Cow;

use mail_parser::{MessageParser, PartKind};
use serde::{Deserialize, Serialize};

use super::{Attachment, html};
use crate::{EvidenceProvenance, LossKind, Parsed, Result, invalid, limit_input, loss};

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Email {
    /// Headers in wire order, including repeated headers.
    pub headers: Vec<(String, String)>,
    pub paragraphs: Vec<String>,
    pub attachments: Vec<Attachment>,
}

/// Parse a MIME message. Attachments are hashed after MIME transfer decoding.
pub fn eml(bytes: &[u8]) -> Result<Parsed<Email>> {
    limit_input(bytes)?;
    let message = MessageParser::default()
        .max_parts(512)
        .max_encoded_nesting(8)
        .parse(bytes)
        .ok_or_else(|| invalid("EML", "missing MIME message"))?;
    let mut losses = Vec::new();
    let mut paragraphs = Vec::new();
    let headers = message
        .headers()
        .iter()
        .map(|header| {
            let name = header.name().as_str().to_owned();
            let value = String::from_utf8_lossy(header.raw_value())
                .trim()
                .to_owned();
            (name, value)
        })
        .collect();
    for part in message.text_body() {
        let Some(text) = part.text() else { continue };
        if matches!(part.kind(), PartKind::Html) {
            let (value, html_losses) = html::extract(&text, Vec::new())?;
            losses.extend(html_losses);
            paragraphs.push(value);
        } else {
            let text = if text.contains("\r\n") {
                Cow::Owned(text.replace("\r\n", "\n"))
            } else {
                text
            };
            paragraphs.extend(
                text.split("\n\n")
                    .map(str::trim)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned),
            );
        }
    }
    let attachments = message
        .attachments()
        .enumerate()
        .map(|(index, part)| {
            let name = part.attachment_name().map_or_else(
                || format!("attachment-{}", index.saturating_add(1)),
                str::to_owned,
            );
            let media_type = part.content_type().map_or_else(
                || "application/octet-stream".to_owned(),
                |value| {
                    format!(
                        "{}/{}",
                        value.ctype(),
                        value.subtype().unwrap_or("octet-stream")
                    )
                },
            );
            let (data, problems) = part.decoded_checked();
            if !problems.is_empty() {
                losses.push(loss(
                    LossKind::EncodingReplacement,
                    &name,
                    "MIME transfer decoding reported a problem",
                ));
            }
            Attachment {
                name,
                media_type,
                evidence: EvidenceProvenance::of(&data),
            }
        })
        .collect();
    for part in message
        .parts()
        .filter(mail_parser::MessagePart::has_problems)
    {
        losses.push(loss(
            LossKind::UnsupportedContent,
            format!("MIME part {:?}", part.id()),
            "MIME parser reported incomplete or malformed content",
        ));
    }
    Ok(Parsed::new(
        bytes,
        Email {
            headers,
            paragraphs,
            attachments,
        },
        losses,
    ))
}
