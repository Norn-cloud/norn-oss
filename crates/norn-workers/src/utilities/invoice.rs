use base64::{Engine as _, engine::general_purpose::STANDARD};
use jiff::Timestamp;
use qrcode::{QrCode, render::svg};

use crate::{Artifact, Result, invalid};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Rounding {
    HalfEven,
    HalfUp,
}

/// Calculate VAT in minor units. A rate of 1500 basis points is 15%.
pub fn vat(net_minor: i64, rate_basis_points: u32, rounding: Rounding) -> Result<i64> {
    let numerator = i128::from(net_minor).saturating_mul(i128::from(rate_basis_points));
    let abs = numerator.abs();
    let quotient = abs / 10_000;
    let remainder = abs % 10_000;
    let increment = remainder > 5_000
        || (remainder == 5_000 && (rounding == Rounding::HalfUp || quotient % 2 == 1));
    let result = quotient
        .saturating_add(i128::from(increment))
        .saturating_mul(numerator.signum());
    i64::try_from(result).map_err(|error| invalid("VAT", error))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct TlvField {
    pub tag: u8,
    pub value: Vec<u8>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct QrInvoice<'a> {
    pub seller: &'a str,
    pub vat_number: &'a str,
    pub issued_at: Timestamp,
    pub gross_total: &'a str,
    pub vat_total: &'a str,
}

impl QrInvoice<'_> {
    /// Encode ZATCA invoice QR tags 1–5 using UTF-8 byte lengths. The optional
    /// binary fields are tags 6–9, supplied by the issuer's signing workflow.
    pub fn encode(&self, security: &[TlvField]) -> Result<String> {
        if self.seller.trim().is_empty()
            || self.vat_number.len() != 15
            || !self.vat_number.bytes().all(|ch| ch.is_ascii_digit())
            || !valid_amount(self.gross_total)
            || !valid_amount(self.vat_total)
            || security.iter().any(|field| !(6..=9).contains(&field.tag))
        {
            return Err(invalid(
                "invoice QR",
                "invalid seller, VAT number, amounts, or security tags",
            ));
        }
        let timestamp = format!("{:.0}", self.issued_at);
        let mut fields: Vec<_> = [
            self.seller,
            self.vat_number,
            timestamp.as_str(),
            self.gross_total,
            self.vat_total,
        ]
        .iter()
        .zip(1_u8..)
        .map(|(value, tag)| TlvField {
            tag,
            value: value.as_bytes().to_vec(),
        })
        .collect();
        fields.extend_from_slice(security);
        let payload = encode_tlv(&fields)?;
        if payload.len() > 700 {
            return Err(crate::WorkerError::Limit("ZATCA QR payload"));
        }
        Ok(payload)
    }
}

/// Encode unique ascending tags and one-byte lengths as Base64.
pub fn encode_tlv(fields: &[TlvField]) -> Result<String> {
    let mut previous = 0;
    let mut encoded = Vec::new();
    for field in fields {
        validate_tag(field.tag, previous)?;
        let length = u8::try_from(field.value.len())
            .map_err(|error| invalid("invoice TLV length", error))?;
        encoded.extend([field.tag, length]);
        encoded.extend_from_slice(&field.value);
        previous = field.tag;
    }
    if encoded.is_empty() {
        return Err(invalid("invoice TLV", "no fields"));
    }
    Ok(STANDARD.encode(encoded))
}

/// Decode and validate the tag order and boundaries of a ZATCA TLV payload.
pub fn decode_tlv(input: &str) -> Result<Vec<TlvField>> {
    if input.len() > 4096 {
        return Err(crate::WorkerError::Limit("invoice QR payload"));
    }
    let bytes = STANDARD
        .decode(input)
        .map_err(|error| invalid("invoice TLV Base64", error))?;
    let mut remaining = bytes.as_slice();
    let mut fields = Vec::new();
    let mut previous = 0;
    while !remaining.is_empty() {
        let [tag, length, rest @ ..] = remaining else {
            return Err(invalid("invoice TLV", "truncated field header"));
        };
        validate_tag(*tag, previous)?;
        let (value, rest) = rest
            .split_at_checked(usize::from(*length))
            .ok_or_else(|| invalid("invoice TLV", "truncated field"))?;
        fields.push(TlvField {
            tag: *tag,
            value: value.to_vec(),
        });
        previous = *tag;
        remaining = rest;
    }
    if fields.is_empty() {
        return Err(invalid("invoice TLV", "no fields"));
    }
    Ok(fields)
}

/// Turn a validated Base64 TLV payload into a printable SVG QR symbol.
pub fn qr_svg(payload: &str) -> Result<Artifact> {
    decode_tlv(payload)?;
    let qr = QrCode::new(payload).map_err(|error| invalid("invoice QR", error))?;
    let svg = qr.render::<svg::Color<'_>>().build();
    Ok(Artifact::new(
        payload.as_bytes(),
        svg.into_bytes(),
        Vec::new(),
    ))
}

fn validate_tag(tag: u8, previous: u8) -> Result<()> {
    if tag <= previous || tag > 9 {
        return Err(invalid(
            "invoice TLV",
            "tags must be unique, ascending, and between 1 and 9",
        ));
    }
    Ok(())
}

fn valid_amount(amount: &str) -> bool {
    amount.split_once('.').is_some_and(|(whole, fraction)| {
        !whole.is_empty()
            && whole.bytes().all(|ch| ch.is_ascii_digit())
            && fraction.len() == 2
            && fraction.bytes().all(|ch| ch.is_ascii_digit())
    })
}
