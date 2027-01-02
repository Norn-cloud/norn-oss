use std::borrow::Cow;
use std::str;

use unicode_normalization::UnicodeNormalization;

use crate::byte_len::CanonicalSink;
use crate::{
    MAX_CANONICAL_NUMBER_BYTES, MAX_JSON_NESTING_DEPTH, charge_number_bytes, hex_value, is_nfc,
    normalize_number_slow, plain_ascii_prefix_len, write_string_raw,
};

pub(crate) fn is_canonical_norn1(bytes: &[u8]) -> bool {
    let mut validator = CanonicalValidator { bytes, pos: 0 };
    validator.validate_value(0) && validator.pos == bytes.len()
}

pub(crate) fn try_canonicalize_borrowed<S: CanonicalSink>(bytes: &[u8], sink: &mut S) -> bool {
    let Ok(text) = str::from_utf8(bytes) else {
        return false;
    };
    let mut parser = BorrowedParser {
        text,
        bytes,
        pos: 0,
        number_bytes: 0,
    };
    let Some(value) = parser.parse_document() else {
        return false;
    };
    write_borrowed(&value, sink);
    true
}

struct CanonicalValidator<'a> {
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> CanonicalValidator<'a> {
    fn validate_value(&mut self, depth: usize) -> bool {
        let Some(&byte) = self.bytes.get(self.pos) else {
            return false;
        };
        match byte {
            b'"' => self.validate_string_value(),
            b'{' => self.validate_object(depth),
            b'[' => self.validate_array(depth),
            b'-' | b'0'..=b'9' => self.validate_number(),
            b't' => self.consume_exact(b"true"),
            b'f' => self.consume_exact(b"false"),
            b'n' => self.consume_exact(b"null"),
            _ => false,
        }
    }

    #[inline]
    fn consume_exact(&mut self, literal: &[u8]) -> bool {
        if self
            .bytes
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(literal))
        {
            self.pos = self.pos.wrapping_add(literal.len());
            true
        } else {
            false
        }
    }

    fn validate_array(&mut self, depth: usize) -> bool {
        self.pos = self.pos.wrapping_add(1);
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos = self.pos.wrapping_add(1);
            return true;
        }
        let child_depth = depth.wrapping_add(1);
        if child_depth > MAX_JSON_NESTING_DEPTH {
            return false;
        }
        loop {
            if !self.validate_value(child_depth) {
                return false;
            }
            match self.bytes.get(self.pos) {
                Some(&b',') => {
                    self.pos = self.pos.wrapping_add(1);
                }
                Some(&b']') => {
                    self.pos = self.pos.wrapping_add(1);
                    return true;
                }
                _ => return false,
            }
        }
    }

    fn validate_object(&mut self, depth: usize) -> bool {
        self.pos = self.pos.wrapping_add(1);
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos = self.pos.wrapping_add(1);
            return true;
        }
        let child_depth = depth.wrapping_add(1);
        if child_depth > MAX_JSON_NESTING_DEPTH {
            return false;
        }
        let mut prev_key: Option<&'a [u8]> = None;
        loop {
            let Some(key) = self.validate_unescaped_key() else {
                return false;
            };
            if let Some(prev) = prev_key
                && prev >= key
            {
                return false;
            }
            prev_key = Some(key);
            if self.bytes.get(self.pos) != Some(&b':') {
                return false;
            }
            self.pos = self.pos.wrapping_add(1);
            if !self.validate_value(child_depth) {
                return false;
            }
            match self.bytes.get(self.pos) {
                Some(&b',') => {
                    self.pos = self.pos.wrapping_add(1);
                }
                Some(&b'}') => {
                    self.pos = self.pos.wrapping_add(1);
                    return true;
                }
                _ => return false,
            }
        }
    }

    #[inline]
    fn validate_unescaped_key(&mut self) -> Option<&'a [u8]> {
        if self.bytes.get(self.pos) != Some(&b'"') {
            return None;
        }
        self.pos = self.pos.wrapping_add(1);
        let start = self.pos;
        let rest = self.bytes.get(start..)?;
        let plain = plain_ascii_prefix_len(rest);
        self.pos = start.wrapping_add(plain);
        if self.bytes.get(self.pos) == Some(&b'"') {
            let key = self.bytes.get(start..self.pos)?;
            self.pos = self.pos.wrapping_add(1);
            return Some(key);
        }
        while let Some(&byte) = self.bytes.get(self.pos) {
            if byte == b'"' {
                let raw = self.bytes.get(start..self.pos)?;
                let text = str::from_utf8(raw).ok()?;
                if !is_nfc(text) {
                    return None;
                }
                self.pos = self.pos.wrapping_add(1);
                return Some(raw);
            }
            if byte < 0x20 || byte == b'\\' {
                return None;
            }
            self.pos = self.pos.wrapping_add(1);
        }
        None
    }

    #[inline]
    fn validate_string_value(&mut self) -> bool {
        self.pos = self.pos.wrapping_add(1);
        let start = self.pos;
        let Some(rest) = self.bytes.get(start..) else {
            return false;
        };
        let plain = plain_ascii_prefix_len(rest);
        self.pos = start.wrapping_add(plain);
        if self.bytes.get(self.pos) == Some(&b'"') {
            self.pos = self.pos.wrapping_add(1);
            return true;
        }
        self.validate_string_value_slow(start)
    }

    fn validate_string_value_slow(&mut self, start: usize) -> bool {
        let mut has_escape = false;
        let mut has_non_ascii = false;
        while let Some(&byte) = self.bytes.get(self.pos) {
            match byte {
                b'"' => {
                    if has_non_ascii {
                        if has_escape {
                            return false;
                        }
                        let Some(raw) = self.bytes.get(start..self.pos) else {
                            return false;
                        };
                        let Ok(slice) = str::from_utf8(raw) else {
                            return false;
                        };
                        if !is_nfc(slice) {
                            return false;
                        }
                    }
                    self.pos = self.pos.wrapping_add(1);
                    return true;
                }
                b'\\' => {
                    if has_non_ascii {
                        return false;
                    }
                    has_escape = true;
                    self.pos = self.pos.wrapping_add(1);
                    if !self.validate_canonical_escape() {
                        return false;
                    }
                    if let Some(rest) = self.bytes.get(self.pos..) {
                        self.pos = self.pos.wrapping_add(plain_ascii_prefix_len(rest));
                    }
                }
                0x00..=0x1f => return false,
                0x80..=0xff => {
                    if has_escape {
                        return false;
                    }
                    has_non_ascii = true;
                    self.pos = self.pos.wrapping_add(1);
                }
                _ => {
                    self.pos = self.pos.wrapping_add(1);
                }
            }
        }
        false
    }

    #[inline]
    fn validate_canonical_escape(&mut self) -> bool {
        let Some(&esc) = self.bytes.get(self.pos) else {
            return false;
        };
        match esc {
            b'"' | b'\\' | b'b' | b'f' | b'n' | b'r' | b't' => {
                self.pos = self.pos.wrapping_add(1);
                true
            }
            b'u' => {
                let hex_start = self.pos.wrapping_add(1);
                let Some(hex_end) = hex_start.checked_add(4) else {
                    return false;
                };
                let Some(&[d0, d1, d2, d3]) = self.bytes.get(hex_start..hex_end) else {
                    return false;
                };
                let is_canonical_ctrl = d0 == b'0'
                    && d1 == b'0'
                    && ((d2 == b'0' && matches!(d3, b'0'..=b'7' | b'b' | b'e' | b'f'))
                        || (d2 == b'1' && matches!(d3, b'0'..=b'9' | b'a'..=b'f')));
                if is_canonical_ctrl {
                    self.pos = hex_end;
                    true
                } else {
                    false
                }
            }
            _ => false,
        }
    }

    #[inline]
    fn validate_number(&mut self) -> bool {
        let start = self.pos;
        let negative = self.bytes.get(self.pos) == Some(&b'-');
        if negative {
            self.pos = self.pos.wrapping_add(1);
        }
        match self.bytes.get(self.pos) {
            Some(&b'0') => {
                self.pos = self.pos.wrapping_add(1);
                if self.bytes.get(self.pos) == Some(&b'.') {
                    if !self.validate_canonical_fraction() {
                        return false;
                    }
                } else if negative {
                    return false;
                }
            }
            Some(b'1'..=b'9') => {
                self.pos = self.pos.wrapping_add(1);
                if let Some(rest) = self.bytes.get(self.pos..) {
                    let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
                    self.pos = self.pos.wrapping_add(digits);
                }
                if self.bytes.get(self.pos) == Some(&b'.') && !self.validate_canonical_fraction() {
                    return false;
                }
            }
            _ => return false,
        }
        self.pos.wrapping_sub(start) <= MAX_CANONICAL_NUMBER_BYTES
    }

    #[inline]
    fn validate_canonical_fraction(&mut self) -> bool {
        self.pos = self.pos.wrapping_add(1);
        let Some(rest) = self.bytes.get(self.pos..) else {
            return false;
        };
        let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
        if digits == 0 {
            return false;
        }
        let last = rest.get(digits.wrapping_sub(1)).copied().unwrap_or(0);
        if !matches!(last, b'1'..=b'9') {
            return false;
        }
        self.pos = self.pos.wrapping_add(digits);
        true
    }
}

enum BorrowedStr<'a> {
    Plain(&'a str),
    Owned(String),
}

impl BorrowedStr<'_> {
    #[inline]
    fn as_str(&self) -> &str {
        match self {
            Self::Plain(text) => text,
            Self::Owned(text) => text.as_str(),
        }
    }
}

enum BorrowedValue<'a> {
    Null,
    Bool(bool),
    Number(Cow<'a, str>),
    String(BorrowedStr<'a>),
    Array(Vec<BorrowedValue<'a>>),
    Object(Vec<(BorrowedStr<'a>, BorrowedValue<'a>)>),
}

struct BorrowedParser<'a> {
    text: &'a str,
    bytes: &'a [u8],
    pos: usize,
    number_bytes: usize,
}

impl<'a> BorrowedParser<'a> {
    fn parse_document(&mut self) -> Option<BorrowedValue<'a>> {
        self.skip_ws();
        let value = self.parse_value(0)?;
        self.skip_ws();
        (self.pos == self.bytes.len()).then_some(value)
    }

    fn parse_value(&mut self, depth: usize) -> Option<BorrowedValue<'a>> {
        self.skip_ws();
        if depth > MAX_JSON_NESTING_DEPTH {
            return None;
        }
        match self.bytes.get(self.pos)? {
            b'"' => self.parse_string().map(BorrowedValue::String),
            b'{' => self.parse_object(depth),
            b'[' => self.parse_array(depth),
            b'-' | b'0'..=b'9' => self.parse_number().map(BorrowedValue::Number),
            b't' => self
                .consume_exact(b"true")
                .then_some(BorrowedValue::Bool(true)),
            b'f' => self
                .consume_exact(b"false")
                .then_some(BorrowedValue::Bool(false)),
            b'n' => self.consume_exact(b"null").then_some(BorrowedValue::Null),
            _ => None,
        }
    }

    fn parse_array(&mut self, depth: usize) -> Option<BorrowedValue<'a>> {
        self.pos = self.pos.wrapping_add(1);
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b']') {
            self.pos = self.pos.wrapping_add(1);
            return Some(BorrowedValue::Array(Vec::new()));
        }
        let child_depth = depth.wrapping_add(1);
        if child_depth > MAX_JSON_NESTING_DEPTH {
            return None;
        }
        let mut items = Vec::new();
        loop {
            items.push(self.parse_value(child_depth)?);
            self.skip_ws();
            match self.bytes.get(self.pos)? {
                b',' => {
                    self.pos = self.pos.wrapping_add(1);
                }
                b']' => {
                    self.pos = self.pos.wrapping_add(1);
                    return Some(BorrowedValue::Array(items));
                }
                _ => return None,
            }
        }
    }

    fn parse_object(&mut self, depth: usize) -> Option<BorrowedValue<'a>> {
        self.pos = self.pos.wrapping_add(1);
        self.skip_ws();
        if self.bytes.get(self.pos) == Some(&b'}') {
            self.pos = self.pos.wrapping_add(1);
            return Some(BorrowedValue::Object(Vec::new()));
        }
        let child_depth = depth.wrapping_add(1);
        if child_depth > MAX_JSON_NESTING_DEPTH {
            return None;
        }
        let mut entries: Vec<(BorrowedStr<'a>, BorrowedValue<'a>)> = Vec::new();
        let mut strictly_sorted = true;
        loop {
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b'"') {
                return None;
            }
            let key = self.parse_string()?;
            if let Some((prev, _)) = entries.last()
                && prev.as_str() >= key.as_str()
            {
                strictly_sorted = false;
            }
            self.skip_ws();
            if self.bytes.get(self.pos) != Some(&b':') {
                return None;
            }
            self.pos = self.pos.wrapping_add(1);
            let value = self.parse_value(child_depth)?;
            entries.push((key, value));
            self.skip_ws();
            match self.bytes.get(self.pos)? {
                b',' => {
                    self.pos = self.pos.wrapping_add(1);
                }
                b'}' => {
                    self.pos = self.pos.wrapping_add(1);
                    if !strictly_sorted {
                        entries
                            .sort_unstable_by(|left, right| left.0.as_str().cmp(right.0.as_str()));
                        if entries.windows(2).any(
                            |pair| matches!(pair, [left, right] if left.0.as_str() == right.0.as_str()),
                        ) {
                            return None;
                        }
                    }
                    return Some(BorrowedValue::Object(entries));
                }
                _ => return None,
            }
        }
    }

    #[inline]
    fn parse_string(&mut self) -> Option<BorrowedStr<'a>> {
        self.pos = self.pos.wrapping_add(1);
        let start = self.pos;
        let rest = self.bytes.get(start..)?;
        let plain = plain_ascii_prefix_len(rest);
        self.pos = start.wrapping_add(plain);
        if self.bytes.get(self.pos) == Some(&b'"') {
            let slice = self.text.get(start..self.pos)?;
            self.pos = self.pos.wrapping_add(1);
            return Some(BorrowedStr::Plain(slice));
        }
        self.parse_string_slow(start)
    }

    fn parse_string_slow(&mut self, start: usize) -> Option<BorrowedStr<'a>> {
        while self
            .bytes
            .get(self.pos)
            .is_some_and(|&byte| byte >= 0x20 && byte != b'"' && byte != b'\\')
        {
            self.pos = self.pos.wrapping_add(1);
        }
        if self.bytes.get(self.pos) == Some(&b'"') {
            let slice = self.text.get(start..self.pos)?;
            self.pos = self.pos.wrapping_add(1);
            return Some(if is_nfc(slice) {
                BorrowedStr::Plain(slice)
            } else {
                BorrowedStr::Owned(slice.nfc().collect())
            });
        }
        let mut out = String::new();
        if self.pos > start {
            out.push_str(self.text.get(start..self.pos)?);
        }
        loop {
            match self.bytes.get(self.pos)? {
                b'"' => {
                    self.pos = self.pos.wrapping_add(1);
                    return Some(if is_nfc(&out) {
                        BorrowedStr::Owned(out)
                    } else {
                        BorrowedStr::Owned(out.nfc().collect())
                    });
                }
                b'\\' => {
                    self.pos = self.pos.wrapping_add(1);
                    self.parse_escape(&mut out)?;
                }
                0x00..=0x1f => return None,
                _ => {
                    let run_start = self.pos;
                    if let Some(rest) = self.bytes.get(self.pos..) {
                        self.pos = self.pos.wrapping_add(plain_ascii_prefix_len(rest));
                    }
                    while self
                        .bytes
                        .get(self.pos)
                        .is_some_and(|&byte| byte >= 0x20 && byte != b'"' && byte != b'\\')
                    {
                        self.pos = self.pos.wrapping_add(1);
                    }
                    out.push_str(self.text.get(run_start..self.pos)?);
                }
            }
        }
    }

    fn parse_escape(&mut self, out: &mut String) -> Option<()> {
        let esc = *self.bytes.get(self.pos)?;
        self.pos = self.pos.wrapping_add(1);
        match esc {
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'b' => out.push('\u{8}'),
            b'f' => out.push('\u{c}'),
            b'n' => out.push('\n'),
            b'r' => out.push('\r'),
            b't' => out.push('\t'),
            b'u' => {
                let first = self.parse_hex_u16()?;
                let ch = if (0xD800..=0xDBFF).contains(&first) {
                    if self.bytes.get(self.pos) != Some(&b'\\')
                        || self.bytes.get(self.pos.wrapping_add(1)) != Some(&b'u')
                    {
                        return None;
                    }
                    self.pos = self.pos.wrapping_add(2);
                    let second = self.parse_hex_u16()?;
                    if !(0xDC00..=0xDFFF).contains(&second) {
                        return None;
                    }
                    let high = u32::from(first).checked_sub(0xD800)?;
                    let low = u32::from(second).checked_sub(0xDC00)?;
                    let codepoint = 0x1_0000_u32
                        .checked_add(high.checked_mul(0x400)?)?
                        .checked_add(low)?;
                    char::from_u32(codepoint)?
                } else if (0xDC00..=0xDFFF).contains(&first) {
                    return None;
                } else {
                    char::from_u32(u32::from(first))?
                };
                out.push(ch);
            }
            _ => return None,
        }
        Some(())
    }

    fn parse_hex_u16(&mut self) -> Option<u16> {
        let end = self.pos.checked_add(4)?;
        let digits = self.bytes.get(self.pos..end)?;
        let mut value = 0_u16;
        for &digit in digits {
            let nibble = hex_value(digit)?;
            value = value.checked_mul(16)?.checked_add(u16::from(nibble))?;
        }
        self.pos = end;
        Some(value)
    }

    fn parse_number(&mut self) -> Option<Cow<'a, str>> {
        let start = self.pos;
        let negative = self.bytes.get(self.pos) == Some(&b'-');
        if negative {
            self.pos = self.pos.wrapping_add(1);
        }
        let mut canonical = true;
        match self.bytes.get(self.pos)? {
            b'0' => {
                self.pos = self.pos.wrapping_add(1);
                if self.bytes.get(self.pos).is_some_and(u8::is_ascii_digit) {
                    return None;
                }
                if negative {
                    canonical = false;
                }
            }
            b'1'..=b'9' => {
                self.pos = self.pos.wrapping_add(1);
                self.consume_digits();
            }
            _ => return None,
        }
        if self.bytes.get(self.pos) == Some(&b'.') {
            self.pos = self.pos.wrapping_add(1);
            let frac_start = self.pos;
            self.consume_digits();
            if self.pos == frac_start {
                return None;
            }
            let last = self
                .bytes
                .get(self.pos.wrapping_sub(1))
                .copied()
                .unwrap_or(0);
            canonical = matches!(last, b'1'..=b'9');
        }
        if matches!(self.bytes.get(self.pos), Some(b'e' | b'E')) {
            canonical = false;
            self.pos = self.pos.wrapping_add(1);
            if matches!(self.bytes.get(self.pos), Some(b'+' | b'-')) {
                self.pos = self.pos.wrapping_add(1);
            }
            let exp_start = self.pos;
            self.consume_digits();
            if self.pos == exp_start {
                return None;
            }
        }
        let raw = self.text.get(start..self.pos)?;
        if canonical {
            charge_number_bytes(raw, start, raw.len(), &mut self.number_bytes).ok()?;
            Some(Cow::Borrowed(raw))
        } else {
            normalize_number_slow(raw, start, &mut self.number_bytes)
                .ok()
                .map(Cow::Owned)
        }
    }

    #[inline]
    fn consume_digits(&mut self) {
        if let Some(rest) = self.bytes.get(self.pos..) {
            let digits = rest.iter().take_while(|byte| byte.is_ascii_digit()).count();
            self.pos = self.pos.wrapping_add(digits);
        }
    }

    #[inline]
    fn consume_exact(&mut self, literal: &[u8]) -> bool {
        if self
            .bytes
            .get(self.pos..)
            .is_some_and(|rest| rest.starts_with(literal))
        {
            self.pos = self.pos.wrapping_add(literal.len());
            true
        } else {
            false
        }
    }

    #[inline]
    fn skip_ws(&mut self) {
        if !matches!(self.bytes.get(self.pos), Some(b' ' | b'\n' | b'\r' | b'\t')) {
            return;
        }
        if let Some(rest) = self.bytes.get(self.pos..) {
            let ws = rest
                .iter()
                .take_while(|&&byte| matches!(byte, b' ' | b'\n' | b'\r' | b'\t'))
                .count();
            self.pos = self.pos.wrapping_add(ws);
        }
    }
}

#[inline]
fn write_borrowed_str<S: CanonicalSink>(value: &BorrowedStr<'_>, sink: &mut S) {
    match value {
        BorrowedStr::Plain(plain) => {
            sink.push_char('"');
            sink.push_str(plain);
            sink.push_char('"');
        }
        BorrowedStr::Owned(decoded) => write_string_raw(decoded, sink),
    }
}

fn write_borrowed<S: CanonicalSink>(value: &BorrowedValue<'_>, sink: &mut S) {
    match value {
        BorrowedValue::Null => sink.push_str("null"),
        BorrowedValue::Bool(flag) => sink.push_str(if *flag { "true" } else { "false" }),
        BorrowedValue::Number(token) => sink.push_str(token),
        BorrowedValue::String(text) => write_borrowed_str(text, sink),
        BorrowedValue::Array(items) => {
            sink.push_char('[');
            for (idx, item) in items.iter().enumerate() {
                if idx != 0 {
                    sink.push_char(',');
                }
                write_borrowed(item, sink);
            }
            sink.push_char(']');
        }
        BorrowedValue::Object(entries) => {
            sink.push_char('{');
            for (idx, (key, item)) in entries.iter().enumerate() {
                if idx != 0 {
                    sink.push_char(',');
                }
                write_borrowed_str(key, sink);
                sink.push_char(':');
                write_borrowed(item, sink);
            }
            sink.push_char('}');
        }
    }
}
