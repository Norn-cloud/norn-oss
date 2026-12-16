#![doc = " Zero-allocation UTF-8 byte-length counting and streaming sink abstraction"]
#![doc = " for Norn1 canonical JSON."]

use serde::Serialize;

use crate::direct;
use crate::{CanonicalJsonError, canonical_json_of_text, parse, write_value};

#[doc = " Destination for Norn1 canonical JSON output: a materialized [`String`], a"]
#[doc = " streaming [`crate::Sha256Sink`], or a zero-allocation [`ByteCounter`]."]
pub trait CanonicalSink {
    #[doc = " Append one Unicode scalar value."]
    fn push_char(&mut self, ch: char);
    #[doc = " Append a UTF-8 string slice."]
    fn push_str(&mut self, text: &str);
    #[doc = " Append a `\\uXXXX` escape for a control character (`ch < '\\u{20}'`)."]
    fn push_unicode_escape(&mut self, ch: char);
}

impl CanonicalSink for String {
    #[inline]
    fn push_char(&mut self, ch: char) {
        self.push(ch);
    }

    #[inline]
    fn push_str(&mut self, text: &str) {
        self.push_str(text);
    }

    fn push_unicode_escape(&mut self, ch: char) {
        #[expect(
            clippy::let_underscore_must_use,
            reason = "fmt::Write for String is infallible; its trait signature still returns Result"
        )]
        let _ = std::fmt::Write::write_fmt(self, format_args!("\\u{:04x}", u32::from(ch)));
    }
}

#[doc = " Zero-allocation [`CanonicalSink`] that counts exact UTF-8 byte length."]
#[derive(Debug, Default, Clone, Copy)]
pub struct ByteCounter {
    count: usize,
    overflowed: bool,
}

impl ByteCounter {
    #[doc = " Create a counter starting at zero bytes."]
    #[must_use]
    pub const fn new() -> Self {
        Self {
            count: 0,
            overflowed: false,
        }
    }

    #[doc = " Return the current byte count (or `usize::MAX` if overflowed)."]
    #[must_use]
    pub const fn len(&self) -> usize {
        if self.overflowed {
            usize::MAX
        } else {
            self.count
        }
    }

    #[doc = " Return whether zero bytes have been written."]
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        !self.overflowed && self.count == 0
    }

    #[inline]
    fn add(&mut self, bytes: usize) {
        if let Some(next) = self.count.checked_add(bytes) {
            self.count = next;
        } else {
            self.overflowed = true;
        }
    }

    #[doc = " Finish counting and return the exact UTF-8 byte length."]
    #[doc = ""]
    #[doc = " # Errors"]
    #[doc = ""]
    #[doc = " Returns [`CanonicalJsonError::Serialize`] if the byte count overflowed `usize`."]
    pub fn finish(self) -> Result<usize, CanonicalJsonError> {
        if self.overflowed {
            return Err(CanonicalJsonError::Serialize {
                message: "canonical JSON byte length overflow".to_owned(),
            });
        }
        Ok(self.count)
    }
}

impl CanonicalSink for ByteCounter {
    #[inline]
    fn push_char(&mut self, ch: char) {
        self.add(ch.len_utf8());
    }

    #[inline]
    fn push_str(&mut self, text: &str) {
        self.add(text.len());
    }

    #[inline]
    fn push_unicode_escape(&mut self, _ch: char) {
        self.add(6);
    }
}

#[doc = " Exact UTF-8 byte length of [`crate::canonical_json_of`] for `value`, counted"]
#[doc = " without allocating the final canonical output buffer or intermediate AST."]
#[doc = ""]
#[doc = " Enforces every validation and canonicalization rule of"]
#[doc = " [`crate::canonical_json_of`] (nesting depth, NFC duplicate-key checks,"]
#[doc = " number validation and expansion budgets), returning the exact same length"]
#[doc = " and errors as `canonical_json_of(value).map(|bytes| bytes.len())`."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`crate::canonical_json_of`]."]
#[doc = ""]
#[doc = " # Panics"]
#[doc = ""]
#[doc = " Debug builds only: if the direct byte count and the text path ever produce"]
#[doc = " different lengths, which is a bug in this crate."]
pub fn canonical_json_byte_len<T: Serialize + ?Sized>(
    value: &T,
) -> Result<usize, CanonicalJsonError> {
    let mut counter = ByteCounter::new();
    if direct::stream_into(value, &mut counter)
        && let Ok(len) = counter.finish()
    {
        #[cfg(debug_assertions)]
        assert_eq!(
            canonical_json_of_text(value).map(|bytes| bytes.len()),
            Ok(len),
            "the direct Norn1 byte length differs from the text path"
        );
        return Ok(len);
    }
    canonical_json_byte_len_text(value)
}

#[doc = " Alias for [`canonical_json_byte_len`]: exact Norn1 UTF-8 byte length of"]
#[doc = " `value` streamed directly into a [`ByteCounter`]."]
#[doc = ""]
#[doc = " # Errors"]
#[doc = ""]
#[doc = " As [`canonical_json_byte_len`]."]
pub fn byte_len_of<T: Serialize + ?Sized>(value: &T) -> Result<usize, CanonicalJsonError> {
    canonical_json_byte_len(value)
}

fn canonical_json_byte_len_text<T: Serialize + ?Sized>(
    value: &T,
) -> Result<usize, CanonicalJsonError> {
    let bytes = serde_json::to_vec(value).map_err(|error| CanonicalJsonError::Serialize {
        message: error.to_string(),
    })?;
    let tree = parse(&bytes)?;
    let mut counter = ByteCounter::new();
    let mut number_bytes = 0;
    write_value(&tree, &mut counter, 0, false, &mut number_bytes)?;
    counter.finish()
}
